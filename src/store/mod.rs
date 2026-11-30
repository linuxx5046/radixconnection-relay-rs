//! Capa de almacenamiento.
//!
//! Replica las cuatro operaciones del `model.ts` original con las mismas claves
//! y los mismos valores en Redis, para poder convivir con instancias Bun:
//!
//! | original   | aquí          | Redis                                   |
//! |------------|---------------|-----------------------------------------|
//! | `setItem`  | `add_item`    | SADD + EXPIRE (atómico, script Lua)     |
//! | `getItems` | `take_items`  | SMEMBERS + DEL (atómico, script Lua)    |
//! | `set`      | `set_value`   | SET key value EX ttl                    |
//! | `get`      | `take_value`  | GETDEL                                  |
//!
//! Correcciones respecto al original (sin cambiar respuestas válidas):
//! - `take_items` es atómico: ya no se pierde un dato que llegue entre SMEMBERS y DEL.
//! - `add_item` respeta `MAX_ITEMS_PER_KEY` (devuelve 429 si el set está lleno).
//!   Añadir un valor que ya existe siempre se permite (no hace crecer el set) y,
//!   como en el original, renueva el TTL.
//! - Todas las operaciones tienen timeout (`REDIS_COMMAND_TIMEOUT_MS`).

mod memory;
mod redis;

use std::collections::HashMap;
use std::time::Instant;

use crate::config::{Config, StoreBackend};
use crate::error::{AppError, AppResult};
use crate::metrics::{elapsed_ms, metrics};

pub use self::memory::MemoryStore;
pub use self::redis::RedisStore;

/// Resultado de `add_item`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddOutcome {
    Added,
    /// El set ya tiene `MAX_ITEMS_PER_KEY` elementos distintos.
    Full,
}

#[derive(Clone)]
pub enum Store {
    Redis(RedisStore),
    Memory(MemoryStore),
}

impl Store {
    /// Crea el backend configurado. Con Redis, la conexión se establece en segundo
    /// plano con reintentos (como el original, el servidor arranca aunque Redis no
    /// esté disponible todavía; mientras tanto las operaciones devuelven 500).
    pub fn from_config(config: &Config) -> Self {
        let max_items = config.limits.max_items_per_key;
        match config.store_backend {
            StoreBackend::Redis => Store::Redis(RedisStore::connect_in_background(
                config.redis.clone(),
                max_items,
            )),
            StoreBackend::Memory => {
                tracing::warn!(
                    "STORE_BACKEND=memory: datos en memoria del proceso, SOLO para desarrollo y pruebas"
                );
                Store::Memory(MemoryStore::new(config.redis.ttl_secs, max_items))
            }
        }
    }

    /// `true` cuando el backend puede atender operaciones.
    #[cfg_attr(not(test), allow(dead_code))] // solo lo usan los tests
    pub fn is_ready(&self) -> bool {
        match self {
            Store::Redis(s) => s.is_ready(),
            Store::Memory(_) => true,
        }
    }

    /// SADD + EXPIRE. Equivale a `model.setItem`.
    pub async fn add_item(&self, key: &str, value: &str) -> AppResult<()> {
        let start = Instant::now();
        let outcome = match self {
            Store::Redis(s) => s.add_item(key, value).await?,
            Store::Memory(s) => s.add_item(key, value)?,
        };
        metrics().redis_set_time.observe(elapsed_ms(start));
        match outcome {
            AddOutcome::Added => Ok(()),
            AddOutcome::Full => Err(AppError::TooManyRequests("set lleno (MAX_ITEMS_PER_KEY)")),
        }
    }

    /// SMEMBERS + DEL atómico. Equivale a `model.getItems`.
    /// El orden de los elementos no está garantizado (igual que SMEMBERS).
    pub async fn take_items(&self, key: &str) -> AppResult<Vec<String>> {
        let start = Instant::now();
        let items = match self {
            Store::Redis(s) => s.take_items(key).await?,
            Store::Memory(s) => s.take_items(key)?,
        };
        let ms = elapsed_ms(start);
        metrics().redis_get_time.observe(ms);
        // El original solo medía el DEL cuando había datos. Aquí lectura y borrado
        // son una sola operación atómica: se registra su tiempo en ambos histogramas.
        if !items.is_empty() {
            metrics().redis_delete_time.observe(ms);
        }
        Ok(items)
    }

    /// `take_items` para varias claves a la vez (v2 `get`), en paralelo.
    ///
    /// Devuelve un resultado por cada clave de entrada, en el mismo orden.
    /// Las claves repetidas se leen UNA sola vez y reciben el mismo resultado,
    /// lo que reproduce la salida del original (que leía los duplicados antes
    /// de borrarlos y los devolvía todos).
    pub async fn take_items_many(&self, keys: &[String]) -> AppResult<Vec<Vec<String>>> {
        // Claves únicas en orden de primera aparición.
        let mut index: HashMap<&str, usize> = HashMap::with_capacity(keys.len());
        let mut unique: Vec<&str> = Vec::with_capacity(keys.len());
        for k in keys {
            index.entry(k.as_str()).or_insert_with(|| {
                unique.push(k.as_str());
                unique.len() - 1
            });
        }

        let results = futures_util::future::try_join_all(
            unique.iter().map(|k| self.take_items(k)),
        )
        .await?;

        Ok(keys
            .iter()
            .map(|k| results[index[k.as_str()]].clone())
            .collect())
    }

    /// SET key value EX ttl (sobrescribe). Equivale a `model.set`.
    pub async fn set_value(&self, key: &str, value: &str) -> AppResult<()> {
        let start = Instant::now();
        match self {
            Store::Redis(s) => s.set_value(key, value).await?,
            Store::Memory(s) => s.set_value(key, value)?,
        }
        metrics().redis_set_time.observe(elapsed_ms(start));
        Ok(())
    }

    /// GETDEL. Equivale a `model.get`: string vacía → `None` (como `value ? value : undefined`).
    pub async fn take_value(&self, key: &str) -> AppResult<Option<String>> {
        let start = Instant::now();
        let value = match self {
            Store::Redis(s) => s.take_value(key).await?,
            Store::Memory(s) => s.take_value(key)?,
        };
        metrics().redis_get_time.observe(elapsed_ms(start));
        Ok(value.filter(|v| !v.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem(max: usize) -> Store {
        Store::Memory(MemoryStore::new(30, max))
    }

    #[tokio::test]
    async fn take_is_destructive_and_dedupes() {
        let s = mem(0);
        s.add_item("k", "a").await.unwrap();
        s.add_item("k", "a").await.unwrap();
        s.add_item("k", "b").await.unwrap();
        let mut items = s.take_items("k").await.unwrap();
        items.sort();
        assert_eq!(items, vec!["a", "b"]);
        assert!(s.take_items("k").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn max_items_allows_existing_member() {
        let s = mem(2);
        s.add_item("k", "a").await.unwrap();
        s.add_item("k", "b").await.unwrap();
        assert!(matches!(
            s.add_item("k", "c").await,
            Err(AppError::TooManyRequests(_))
        ));
        // Un valor ya presente no hace crecer el set: se acepta.
        s.add_item("k", "a").await.unwrap();
    }

    #[tokio::test]
    async fn take_many_repeats_duplicates() {
        let s = mem(0);
        s.add_item("x", "1").await.unwrap();
        let keys = vec!["x".to_string(), "y".to_string(), "x".to_string()];
        let r = s.take_items_many(&keys).await.unwrap();
        assert_eq!(r, vec![vec!["1".to_string()], vec![], vec!["1".to_string()]]);
    }

    #[tokio::test]
    async fn value_empty_string_is_none() {
        let s = mem(0);
        s.set_value("h", "").await.unwrap();
        assert_eq!(s.take_value("h").await.unwrap(), None);
        s.set_value("h", "pk").await.unwrap();
        s.set_value("h", "pk2").await.unwrap();
        assert_eq!(s.take_value("h").await.unwrap().as_deref(), Some("pk2"));
        assert_eq!(s.take_value("h").await.unwrap(), None);
    }
}

/// Pruebas contra un Redis real. Se ejecutan solo si existe `REDIS_TEST_HOST`:
/// `REDIS_TEST_HOST=127.0.0.1 cargo test -- --test-threads=1`
#[cfg(test)]
mod redis_tests {
    use super::*;
    use crate::config::RedisConfig;
    use std::time::Duration;

    async fn redis_store(max: usize) -> Option<Store> {
        let host = std::env::var("REDIS_TEST_HOST").ok()?;
        let cfg = RedisConfig {
            host,
            port: std::env::var("REDIS_TEST_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(6379),
            cluster_mode: false,
            password: std::env::var("REDIS_TEST_PASSWORD").ok().filter(|p| !p.is_empty()),
            ttl_secs: 2,
            connect_timeout: Duration::from_secs(2),
            command_timeout: Duration::from_secs(2),
        };
        let s = Store::Redis(RedisStore::connect_in_background(cfg, max));
        for _ in 0..50 {
            if s.is_ready() {
                return Some(s);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("no se pudo conectar al Redis de pruebas");
    }

    fn unique(prefix: &str) -> String {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("test-{prefix}-{n}")
    }

    #[tokio::test]
    async fn redis_items_roundtrip() {
        let Some(s) = redis_store(2).await else { return };
        let k = unique("items");
        s.add_item(&k, "a").await.unwrap();
        s.add_item(&k, "a").await.unwrap();
        s.add_item(&k, "b").await.unwrap();
        assert!(matches!(s.add_item(&k, "c").await, Err(AppError::TooManyRequests(_))));
        let mut items = s.take_items(&k).await.unwrap();
        items.sort();
        assert_eq!(items, vec!["a", "b"]);
        assert!(s.take_items(&k).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn redis_value_roundtrip_and_ttl() {
        let Some(s) = redis_store(0).await else { return };
        let k = unique("value");
        s.set_value(&k, "pk").await.unwrap();
        assert_eq!(s.take_value(&k).await.unwrap().as_deref(), Some("pk"));
        assert_eq!(s.take_value(&k).await.unwrap(), None);

        let k2 = unique("ttl");
        s.add_item(&k2, "x").await.unwrap();
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        assert!(s.take_items(&k2).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn redis_take_many() {
        let Some(s) = redis_store(0).await else { return };
        let a = unique("a");
        let b = unique("b");
        s.add_item(&a, "1").await.unwrap();
        let keys = vec![a.clone(), b, a];
        let r = s.take_items_many(&keys).await.unwrap();
        assert_eq!(r, vec![vec!["1".to_string()], vec![], vec!["1".to_string()]]);
    }
}
