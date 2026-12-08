use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::auth::{self, Session};

pub struct CacheEntry {
    pub expires: Instant,
    pub value: Value,
}

/// Estado compartido por el servidor local. Todo vive en memoria salvo la
/// sesión de Google, que se guarda cifrada con DPAPI en %APPDATA%.
pub struct AppState {
    pub client: reqwest::Client,
    cache: Mutex<HashMap<String, CacheEntry>>,
    pub auth: Mutex<Option<Session>>,
    pub auth_guard: tokio::sync::Mutex<()>,
    pub events: tokio::sync::broadcast::Sender<String>,
}

impl AppState {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(crate::media::UA)
            .connect_timeout(Duration::from_secs(10))
            .pool_max_idle_per_host(8)
            .build()
            .expect("cliente HTTP");

        let (events, _) = tokio::sync::broadcast::channel(128);
        let session = auth::load_session();

        Self {
            client,
            cache: Mutex::new(HashMap::new()),
            auth: Mutex::new(session),
            auth_guard: tokio::sync::Mutex::new(()),
            events,
        }
    }

    pub fn cache_get(&self, key: &str) -> Option<Value> {
        let mut cache = self.cache.lock().ok()?;
        match cache.get(key) {
            Some(entry) if entry.expires > Instant::now() => Some(entry.value.clone()),
            Some(_) => {
                cache.remove(key);
                None
            }
            None => None,
        }
    }

    pub fn cache_set(&self, key: String, value: Value, ttl: Duration) {
        if let Ok(mut cache) = self.cache.lock() {
            if cache.len() >= 200 {
                if let Some(oldest) = cache.keys().next().cloned() {
                    cache.remove(&oldest);
                }
            }
            cache.insert(
                key,
                CacheEntry {
                    expires: Instant::now() + ttl,
                    value,
                },
            );
        }
    }
}
