//! Configuración por variables de entorno.
//!
//! Se mantienen EXACTAMENTE los nombres del relay original
//! (`PORT`, `INTERNAL_PORT`, `REDIS_HOST`, `REDIS_PORT`, `REDIS_CLUSTER_MODE`,
//! `REDIS_PASSWORD`, `REDIS_TTL`) con la misma semántica. Las variables nuevas
//! son opcionales y sus valores por defecto no cambian ninguna respuesta válida
//! del original.
//!
//! Diferencia deliberada: si una variable tiene un valor inválido
//! (p. ej. `REDIS_TTL=abc`) el proceso NO arranca y lo dice claramente,
//! en lugar de fallar en cada escritura como hacía el original (`NaN`).

use std::env;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;
use std::time::Duration;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("variable de entorno {name}: valor inválido {value:?} ({reason})")]
    Invalid {
        name: &'static str,
        value: String,
        reason: String,
    },
}

/// Configuración de Redis.
#[derive(Clone)]
pub struct RedisConfig {
    pub host: String,
    pub port: u16,
    /// `REDIS_CLUSTER_MODE == "enabled"` (comparación exacta, igual que el original).
    pub cluster_mode: bool,
    /// `None` si `REDIS_PASSWORD` no existe o está vacía.
    /// A diferencia del original, también se usa en modo cluster.
    pub password: Option<String>,
    /// TTL en segundos aplicado a cada clave (`REDIS_TTL`, por defecto 30).
    pub ttl_secs: u64,
    pub connect_timeout: Duration,
    pub command_timeout: Duration,
}

impl RedisConfig {
    /// URL equivalente a la del original: `redis://HOST:PORT`.
    /// La contraseña se pasa aparte para no dejarla en logs.
    pub fn url(&self) -> String {
        format!("redis://{}:{}", self.host, self.port)
    }
}

// Debug manual para no imprimir nunca la contraseña.
impl std::fmt::Debug for RedisConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("cluster_mode", &self.cluster_mode)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .field("ttl_secs", &self.ttl_secs)
            .field("connect_timeout", &self.connect_timeout)
            .field("command_timeout", &self.command_timeout)
            .finish()
    }
}

/// Límites anti-abuso. Un valor 0 desactiva el límite correspondiente.
#[derive(Debug, Clone)]
pub struct LimitsConfig {
    /// Tamaño máximo del cuerpo HTTP en bytes (`MAX_BODY_BYTES`, por defecto
    /// 102400 = el `proxy-body-size: 100K` del ingress de producción).
    pub max_body_bytes: usize,
    /// Máximo de elementos por set de Redis (`MAX_ITEMS_PER_KEY`, por defecto 1000).
    pub max_items_per_key: usize,
    /// Longitud máxima de `sessionId` en v1 (`MAX_SESSION_ID_LEN`, por defecto 1024).
    pub max_session_id_len: usize,
    /// Peticiones por segundo y por IP (`RATE_LIMIT_PER_SEC`, por defecto 0 = desactivado).
    pub rate_limit_per_sec: u32,
    /// Ráfaga permitida (`RATE_LIMIT_BURST`, por defecto 2 × RATE_LIMIT_PER_SEC).
    pub rate_limit_burst: u32,
    /// Usar `X-Forwarded-For` para la IP del cliente (`TRUST_PROXY_HEADERS`, por defecto false).
    pub trust_proxy_headers: bool,
}

/// Timeouts HTTP.
#[derive(Debug, Clone)]
pub struct HttpConfig {
    /// Tiempo máximo total de una petición (`REQUEST_TIMEOUT_MS`, por defecto 15000).
    pub request_timeout: Duration,
    /// Peticiones concurrentes máximas en la API pública
    /// (`MAX_CONCURRENT_REQUESTS`, por defecto 0 = sin límite).
    pub max_concurrent_requests: usize,
    /// Una línea INFO por petición a la API pública (`ACCESS_LOG`, por defecto false).
    pub access_log: bool,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// API pública (`BIND_ADDR`:`PORT`, por defecto 0.0.0.0:3000).
    pub public_addr: SocketAddr,
    /// Health + métricas (`INTERNAL_BIND_ADDR`:`INTERNAL_PORT`, por defecto 0.0.0.0:3001).
    /// Recomendado en producción: INTERNAL_BIND_ADDR=127.0.0.1 o red interna.
    pub internal_addr: SocketAddr,
    pub redis: RedisConfig,
    pub limits: LimitsConfig,
    pub http: HttpConfig,
    /// Filtro de logs (`LOG_LEVEL`, por defecto "info"; acepta sintaxis de EnvFilter).
    pub log_level: String,
    /// "json" (por defecto, como pino) o "pretty".
    pub log_format: LogFormat,
    /// `STORE_BACKEND`: "redis" (por defecto) o "memory" (solo desarrollo, sin Redis).
    pub store_backend: StoreBackend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreBackend {
    Redis,
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Pretty,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let bind_addr: IpAddr = parse_or("BIND_ADDR", IpAddr::from([0, 0, 0, 0]))?;
        let internal_bind_addr: IpAddr =
            parse_or("INTERNAL_BIND_ADDR", IpAddr::from([0, 0, 0, 0]))?;
        let port: u16 = parse_or("PORT", 3000)?;
        let internal_port: u16 = parse_or("INTERNAL_PORT", 3001)?;

        if bind_addr == internal_bind_addr && port == internal_port {
            return Err(ConfigError::Invalid {
                name: "INTERNAL_PORT",
                value: internal_port.to_string(),
                reason: "coincide con PORT en la misma dirección".into(),
            });
        }

        let ttl_secs: u64 = parse_or("REDIS_TTL", 30)?;
        if ttl_secs == 0 {
            return Err(ConfigError::Invalid {
                name: "REDIS_TTL",
                value: "0".into(),
                reason: "debe ser mayor que 0".into(),
            });
        }

        let redis = RedisConfig {
            host: string_or("REDIS_HOST", "127.0.0.1"),
            port: parse_or("REDIS_PORT", 6379)?,
            cluster_mode: env::var("REDIS_CLUSTER_MODE").as_deref() == Ok("enabled"),
            password: env::var("REDIS_PASSWORD").ok().filter(|p| !p.is_empty()),
            ttl_secs,
            connect_timeout: Duration::from_millis(parse_or("REDIS_CONNECT_TIMEOUT_MS", 5_000)?),
            command_timeout: Duration::from_millis(parse_or("REDIS_COMMAND_TIMEOUT_MS", 3_000)?),
        };

        let rate_limit_per_sec: u32 = parse_or("RATE_LIMIT_PER_SEC", 0)?;
        let limits = LimitsConfig {
            max_body_bytes: parse_or("MAX_BODY_BYTES", 102_400)?,
            max_items_per_key: parse_or("MAX_ITEMS_PER_KEY", 1_000)?,
            max_session_id_len: parse_or("MAX_SESSION_ID_LEN", 1_024)?,
            rate_limit_per_sec,
            rate_limit_burst: parse_or("RATE_LIMIT_BURST", rate_limit_per_sec.saturating_mul(2))?,
            trust_proxy_headers: parse_bool_or("TRUST_PROXY_HEADERS", false)?,
        };

        let http = HttpConfig {
            request_timeout: Duration::from_millis(parse_or("REQUEST_TIMEOUT_MS", 15_000)?),
            max_concurrent_requests: parse_or("MAX_CONCURRENT_REQUESTS", 0)?,
            access_log: parse_bool_or("ACCESS_LOG", false)?,
        };

        let log_format = match string_or("LOG_FORMAT", "json").to_ascii_lowercase().as_str() {
            "json" => LogFormat::Json,
            "pretty" | "text" => LogFormat::Pretty,
            other => {
                return Err(ConfigError::Invalid {
                    name: "LOG_FORMAT",
                    value: other.to_string(),
                    reason: "usa \"json\" o \"pretty\"".into(),
                });
            }
        };

        let store_backend = match string_or("STORE_BACKEND", "redis").to_ascii_lowercase().as_str() {
            "redis" => StoreBackend::Redis,
            "memory" => StoreBackend::Memory,
            other => {
                return Err(ConfigError::Invalid {
                    name: "STORE_BACKEND",
                    value: other.to_string(),
                    reason: "usa \"redis\" o \"memory\"".into(),
                });
            }
        };

        Ok(Config {
            public_addr: SocketAddr::new(bind_addr, port),
            internal_addr: SocketAddr::new(internal_bind_addr, internal_port),
            redis,
            limits,
            http,
            log_level: string_or("LOG_LEVEL", "info"),
            log_format,
            store_backend,
        })
    }
}

/// Devuelve la variable si existe y no está vacía (tras recortar espacios).
fn non_empty(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn string_or(name: &str, default: &str) -> String {
    non_empty(name).unwrap_or_else(|| default.to_string())
}

fn parse_or<T>(name: &'static str, default: T) -> Result<T, ConfigError>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    match non_empty(name) {
        None => Ok(default),
        Some(raw) => raw.parse::<T>().map_err(|e| ConfigError::Invalid {
            name,
            value: raw,
            reason: e.to_string(),
        }),
    }
}

fn parse_bool_or(name: &'static str, default: bool) -> Result<bool, ConfigError> {
    match non_empty(name) {
        None => Ok(default),
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" | "enabled" => Ok(true),
            "0" | "false" | "no" | "off" | "disabled" => Ok(false),
            _ => Err(ConfigError::Invalid {
                name,
                value: raw,
                reason: "se esperaba true/false".into(),
            }),
        },
    }
}
