//! Rate limit por IP (token bucket en memoria, por instancia).
//!
//! - `RATE_LIMIT_PER_SEC` (0 = desactivado) y `RATE_LIMIT_BURST` (por defecto 2×).
//! - Al superarlo → 429 `{"error":"Too Many Requests"}` con `Retry-After: 1`.
//!
//! IP del cliente:
//! - `TRUST_PROXY_HEADERS=false` (por defecto): la IP de la conexión TCP.
//!   Detrás de cloudflared o de un proxy, esa IP es la del proxy (127.0.0.1),
//!   así que TODOS los clientes compartirían el mismo cubo.
//! - `TRUST_PROXY_HEADERS=true`: `CF-Connecting-IP`, si no `X-Forwarded-For`
//!   (primer valor), si no la IP TCP. Actívalo SOLO si el relay no es accesible
//!   directamente, porque esas cabeceras las puede falsificar cualquiera.
//!
//! La tabla de IPs está acotada (`MAX_TRACKED_IPS`) para que no pueda usarse para
//! agotar memoria; las entradas inactivas se purgan cada 30 s.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::AppError;

const MAX_TRACKED_IPS: usize = 200_000;
const IDLE_EVICT_AFTER: Duration = Duration::from_secs(60);

struct Bucket {
    tokens: f64,
    last: Instant,
}

#[derive(Clone)]
pub struct RateLimiter {
    inner: Arc<Inner>,
}

struct Inner {
    per_sec: f64,
    burst: f64,
    trust_proxy_headers: bool,
    buckets: Mutex<HashMap<IpAddr, Bucket>>,
}

impl RateLimiter {
    /// `None` si `per_sec == 0` (desactivado).
    pub fn new(per_sec: u32, burst: u32, trust_proxy_headers: bool) -> Option<Self> {
        if per_sec == 0 {
            return None;
        }
        let burst = burst.max(per_sec).max(1);
        let limiter = RateLimiter {
            inner: Arc::new(Inner {
                per_sec: per_sec as f64,
                burst: burst as f64,
                trust_proxy_headers,
                buckets: Mutex::new(HashMap::new()),
            }),
        };

        // Purga periódica de IPs inactivas.
        let weak = Arc::downgrade(&limiter.inner);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            loop {
                tick.tick().await;
                let Some(inner) = weak.upgrade() else { return };
                let now = Instant::now();
                inner
                    .lock()
                    .retain(|_, b| now.duration_since(b.last) < IDLE_EVICT_AFTER);
            }
        });

        tracing::info!(per_sec, burst, trust_proxy_headers, "rate limit activo");
        Some(limiter)
    }

    /// `true` si la petición de `ip` está permitida (y consume un token).
    pub fn check(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut map = self.inner.lock();

        if !map.contains_key(&ip) && map.len() >= MAX_TRACKED_IPS {
            map.retain(|_, b| now.duration_since(b.last) < IDLE_EVICT_AFTER);
            if map.len() >= MAX_TRACKED_IPS {
                // Tabla llena de IPs activas: se deja pasar antes que bloquear a todos.
                tracing::warn!("rate limit: tabla de IPs llena, petición permitida");
                return true;
            }
        }

        let b = map.entry(ip).or_insert(Bucket {
            tokens: self.inner.burst,
            last: now,
        });
        let elapsed = now.duration_since(b.last).as_secs_f64();
        b.tokens = (b.tokens + elapsed * self.inner.per_sec).min(self.inner.burst);
        b.last = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    pub fn client_ip(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> Option<IpAddr> {
        client_ip(headers, peer, self.inner.trust_proxy_headers)
    }
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<IpAddr, Bucket>> {
        self.buckets.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// IP del cliente según la política de confianza en cabeceras de proxy.
pub fn client_ip(headers: &HeaderMap, peer: Option<IpAddr>, trust_proxy_headers: bool) -> Option<IpAddr> {
    if trust_proxy_headers {
        let from_header = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split(',').next())
                .and_then(|s| s.trim().parse::<IpAddr>().ok())
        };
        if let Some(ip) = from_header("cf-connecting-ip").or_else(|| from_header("x-forwarded-for")) {
            return Some(ip);
        }
    }
    peer
}

pub async fn rate_limit(limiter: RateLimiter, req: Request, next: Next) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    if let Some(ip) = limiter.client_ip(req.headers(), peer)
        && !limiter.check(ip)
    {
        let mut res = AppError::TooManyRequests("rate limit por IP").into_response();
        res.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        return res;
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bucket_allows_burst_then_limits() {
        let rl = RateLimiter::new(1, 3, false).unwrap();
        let ip: IpAddr = "1.2.3.4".parse().unwrap();
        assert!(rl.check(ip));
        assert!(rl.check(ip));
        assert!(rl.check(ip));
        assert!(!rl.check(ip));
        // Otra IP tiene su propio cubo.
        assert!(rl.check("5.6.7.8".parse().unwrap()));
    }

    #[test]
    fn client_ip_policy() {
        let mut h = HeaderMap::new();
        h.insert("cf-connecting-ip", HeaderValue::from_static("9.9.9.9"));
        h.insert("x-forwarded-for", HeaderValue::from_static("8.8.8.8, 10.0.0.1"));
        let peer = Some("127.0.0.1".parse().unwrap());
        assert_eq!(client_ip(&h, peer, false), peer);
        assert_eq!(client_ip(&h, peer, true), Some("9.9.9.9".parse().unwrap()));
        h.remove("cf-connecting-ip");
        assert_eq!(client_ip(&h, peer, true), Some("8.8.8.8".parse().unwrap()));
        h.insert("x-forwarded-for", HeaderValue::from_static("basura"));
        assert_eq!(client_ip(&h, peer, true), peer);
    }
}
