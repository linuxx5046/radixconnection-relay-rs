//! Backend en memoria con la misma semántica que Redis (sets, TTL, lecturas destructivas).
//!
//! SOLO para desarrollo y pruebas (`STORE_BACKEND=memory`): no se comparte entre
//! réplicas y se pierde al reiniciar. Permite probar el relay sin Redis.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::AddOutcome;
use crate::error::{AppError, AppResult};

enum Value {
    Set(HashSet<String>),
    Str(String),
}

struct Entry {
    value: Value,
    expires_at: Instant,
}

#[derive(Clone)]
pub struct MemoryStore {
    data: Arc<Mutex<HashMap<String, Entry>>>,
    ttl: Duration,
    max_items: usize,
}

impl MemoryStore {
    pub fn new(ttl_secs: u64, max_items: usize) -> Self {
        let store = MemoryStore {
            data: Arc::new(Mutex::new(HashMap::new())),
            ttl: Duration::from_secs(ttl_secs),
            max_items,
        };

        // Limpieza periódica de claves caducadas (como la expiración activa de Redis).
        // Si no hay runtime de tokio (p. ej. algunos tests), solo hay expiración perezosa.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(&store.data);
            handle.spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tick.tick().await;
                    let Some(data) = weak.upgrade() else { return };
                    let now = Instant::now();
                    lock(&data).retain(|_, e| e.expires_at > now);
                }
            });
        }

        store
    }

    /// Devuelve la entrada viva de `key`, borrándola si ya caducó.
    fn live<'a>(map: &'a mut HashMap<String, Entry>, key: &str) -> Option<&'a mut Entry> {
        let now = Instant::now();
        if map.get(key).is_some_and(|e| e.expires_at <= now) {
            map.remove(key);
        }
        map.get_mut(key)
    }

    pub fn add_item(&self, key: &str, value: &str) -> AppResult<AddOutcome> {
        let mut map = lock(&self.data);
        let expires_at = Instant::now() + self.ttl;
        match Self::live(&mut map, key) {
            Some(Entry { value: Value::Set(set), expires_at: exp }) => {
                if self.max_items > 0 && !set.contains(value) && set.len() >= self.max_items {
                    return Ok(AddOutcome::Full);
                }
                set.insert(value.to_string());
                *exp = expires_at; // EXPIRE en cada SADD (TTL deslizante, como el original)
            }
            Some(_) => return Err(wrong_type()),
            None => {
                let mut set = HashSet::new();
                set.insert(value.to_string());
                map.insert(key.to_string(), Entry { value: Value::Set(set), expires_at });
            }
        }
        Ok(AddOutcome::Added)
    }

    pub fn take_items(&self, key: &str) -> AppResult<Vec<String>> {
        let mut map = lock(&self.data);
        match Self::live(&mut map, key) {
            Some(Entry { value: Value::Set(_), .. }) => match map.remove(key) {
                Some(Entry { value: Value::Set(set), .. }) => Ok(set.into_iter().collect()),
                _ => Ok(Vec::new()),
            },
            Some(_) => Err(wrong_type()),
            None => Ok(Vec::new()),
        }
    }

    pub fn set_value(&self, key: &str, value: &str) -> AppResult<()> {
        // SET sobrescribe cualquier tipo, igual que en Redis.
        lock(&self.data).insert(
            key.to_string(),
            Entry {
                value: Value::Str(value.to_string()),
                expires_at: Instant::now() + self.ttl,
            },
        );
        Ok(())
    }

    pub fn take_value(&self, key: &str) -> AppResult<Option<String>> {
        let mut map = lock(&self.data);
        match Self::live(&mut map, key) {
            Some(Entry { value: Value::Str(_), .. }) => match map.remove(key) {
                Some(Entry { value: Value::Str(s), .. }) => Ok(Some(s)),
                _ => Ok(None),
            },
            Some(_) => Err(wrong_type()),
            None => Ok(None),
        }
    }
}

fn lock(m: &Mutex<HashMap<String, Entry>>) -> MutexGuard<'_, HashMap<String, Entry>> {
    // Un pánico con el lock tomado no debe tumbar el resto de peticiones.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn wrong_type() -> AppError {
    AppError::Internal(
        "WRONGTYPE Operation against a key holding the wrong kind of value".into(),
    )
}
