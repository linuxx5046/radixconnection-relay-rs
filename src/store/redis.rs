//! Backend Redis (standalone o cluster) con scripts Lua atómicos.
//!
//! Cada script usa una única clave (`KEYS[1]`), así que funciona igual en cluster.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use redis::cluster::ClusterClientBuilder;
use redis::cluster_async::ClusterConnection;
use redis::{Client, FromRedisValue, IntoConnectionInfo, RedisResult, Script};

use super::AddOutcome;
use crate::config::RedisConfig;
use crate::error::{AppError, AppResult};

/// SADD + EXPIRE con tope de elementos.
/// ARGV[1] = valor, ARGV[2] = TTL en segundos, ARGV[3] = máximo de elementos (0 = sin tope).
/// Devuelve 1 si se añadió (o ya existía), 0 si el set está lleno.
const ADD_ITEM_LUA: &str = r#"
local max = tonumber(ARGV[3])
if max > 0
   and redis.call('SISMEMBER', KEYS[1], ARGV[1]) == 0
   and redis.call('SCARD', KEYS[1]) >= max then
  return 0
end
redis.call('SADD', KEYS[1], ARGV[1])
redis.call('EXPIRE', KEYS[1], ARGV[2])
return 1
"#;

/// SMEMBERS + DEL atómico (el DEL solo si había datos, como el original).
const TAKE_ITEMS_LUA: &str = r#"
local m = redis.call('SMEMBERS', KEYS[1])
if #m > 0 then
  redis.call('DEL', KEYS[1])
end
return m
"#;

#[derive(Clone)]
enum Conn {
    Single(ConnectionManager),
    Cluster(ClusterConnection),
}

struct Inner {
    conn: OnceLock<Conn>,
    ttl_secs: u64,
    max_items: usize,
    command_timeout: Duration,
    add_script: Script,
    take_script: Script,
}

#[derive(Clone)]
pub struct RedisStore {
    inner: Arc<Inner>,
}

impl RedisStore {
    /// Devuelve el store inmediatamente y conecta en segundo plano con reintentos
    /// (espera exponencial de 0,5 s a 10 s). Una vez conectado, `ConnectionManager`
    /// y `ClusterConnection` se reconectan solos si se cae la conexión.
    pub fn connect_in_background(cfg: RedisConfig, max_items: usize) -> Self {
        let store = RedisStore {
            inner: Arc::new(Inner {
                conn: OnceLock::new(),
                ttl_secs: cfg.ttl_secs,
                max_items,
                command_timeout: cfg.command_timeout,
                add_script: Script::new(ADD_ITEM_LUA),
                take_script: Script::new(TAKE_ITEMS_LUA),
            }),
        };

        let inner = store.inner.clone();
        tokio::spawn(async move {
            let mut delay = Duration::from_millis(500);
            loop {
                match connect(&cfg).await {
                    Ok(conn) => {
                        let _ = inner.conn.set(conn);
                        tracing::info!(
                            url = %cfg.url(),
                            cluster = cfg.cluster_mode,
                            "conectado a Redis"
                        );
                        return;
                    }
                    Err(e) => {
                        tracing::error!(
                            url = %cfg.url(),
                            error = %e,
                            retry_in_ms = delay.as_millis() as u64,
                            "no se pudo conectar a Redis, reintentando"
                        );
                        tokio::time::sleep(delay).await;
                        delay = (delay * 2).min(Duration::from_secs(10));
                    }
                }
            }
        });

        store
    }

    #[cfg_attr(not(test), allow(dead_code))] // solo lo usan los tests
    pub fn is_ready(&self) -> bool {
        self.inner.conn.get().is_some()
    }

    fn conn(&self) -> AppResult<Conn> {
        self.inner
            .conn
            .get()
            .cloned()
            .ok_or_else(|| AppError::Internal("Redis todavía no está conectado".into()))
    }

    /// Ejecuta una operación con el timeout de comando configurado.
    async fn timed<T>(&self, fut: impl Future<Output = RedisResult<T>>) -> AppResult<T> {
        match tokio::time::timeout(self.inner.command_timeout, fut).await {
            Ok(r) => r.map_err(AppError::from),
            Err(_) => Err(AppError::RedisTimeout),
        }
    }

    pub async fn add_item(&self, key: &str, value: &str) -> AppResult<AddOutcome> {
        let mut inv = self.inner.add_script.key(key);
        inv.arg(value)
            .arg(self.inner.ttl_secs)
            .arg(self.inner.max_items as u64);
        let conn = self.conn()?;
        let added: i64 = self
            .timed(async move {
                match conn {
                    Conn::Single(mut c) => inv.invoke_async(&mut c).await,
                    Conn::Cluster(mut c) => inv.invoke_async(&mut c).await,
                }
            })
            .await?;
        Ok(if added == 1 {
            AddOutcome::Added
        } else {
            AddOutcome::Full
        })
    }

    pub async fn take_items(&self, key: &str) -> AppResult<Vec<String>> {
        let mut inv = self.inner.take_script.key(key);
        // Sin argumentos; `key()` ya deja la invocación lista.
        let inv = &mut inv;
        let conn = self.conn()?;
        // Se leen como bytes para no fallar si otro escritor guardó algo que no es UTF-8.
        let raw: Vec<Vec<u8>> = self
            .timed(async move {
                match conn {
                    Conn::Single(mut c) => inv.invoke_async(&mut c).await,
                    Conn::Cluster(mut c) => inv.invoke_async(&mut c).await,
                }
            })
            .await?;
        Ok(raw.into_iter().map(bytes_to_string).collect())
    }

    pub async fn set_value(&self, key: &str, value: &str) -> AppResult<()> {
        let mut cmd = redis::cmd("SET");
        cmd.arg(key).arg(value).arg("EX").arg(self.inner.ttl_secs);
        let _: redis::Value = self.query(cmd).await?;
        Ok(())
    }

    pub async fn take_value(&self, key: &str) -> AppResult<Option<String>> {
        let mut cmd = redis::cmd("GETDEL");
        cmd.arg(key);
        let raw: Option<Vec<u8>> = self.query(cmd).await?;
        Ok(raw.map(bytes_to_string))
    }

    async fn query<T: FromRedisValue>(&self, cmd: redis::Cmd) -> AppResult<T> {
        let conn = self.conn()?;
        self.timed(async move {
            match conn {
                Conn::Single(mut c) => cmd.query_async(&mut c).await,
                Conn::Cluster(mut c) => cmd.query_async(&mut c).await,
            }
        })
        .await
    }
}

fn bytes_to_string(b: Vec<u8>) -> String {
    String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

async fn connect(cfg: &RedisConfig) -> RedisResult<Conn> {
    if cfg.cluster_mode {
        // Igual que el original: el host configurado es el nodo raíz del cluster.
        // Corrección: también se envía la contraseña (el original la ignoraba en cluster).
        let mut builder = ClusterClientBuilder::new(vec![cfg.url()])
            .connection_timeout(cfg.connect_timeout)
            .response_timeout(cfg.command_timeout);
        if let Some(p) = &cfg.password {
            builder = builder.password(p.clone());
        }
        let client = builder.build()?;
        let conn = tokio::time::timeout(cfg.connect_timeout, client.get_async_connection())
            .await
            .map_err(|_| timeout_error())??;
        Ok(Conn::Cluster(conn))
    } else {
        let mut info = cfg.url().into_connection_info()?;
        if let Some(p) = &cfg.password {
            let settings = info.redis_settings().clone().set_password(p);
            info = info.set_redis_settings(settings);
        }
        let client = Client::open(info)?;
        let mgr_cfg = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(cfg.connect_timeout))
            .set_response_timeout(Some(cfg.command_timeout))
            // Pocos reintentos internos: el bucle de `connect_in_background` ya reintenta
            // y deja constancia en el log de cada fallo.
            .set_number_of_retries(2);
        let conn = tokio::time::timeout(
            cfg.connect_timeout,
            client.get_connection_manager_with_config(mgr_cfg),
        )
        .await
        .map_err(|_| timeout_error())??;
        Ok(Conn::Single(conn))
    }
}

fn timeout_error() -> redis::RedisError {
    redis::RedisError::from(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "timeout conectando a Redis",
    ))
}
