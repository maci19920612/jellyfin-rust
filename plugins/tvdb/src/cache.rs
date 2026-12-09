//! A cache of TheTVDB answers: in memory, and as JSON files in the plugin's data directory so
//! that it survives restarts.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::client::TvdbError;

pub struct Cache {
    dir: PathBuf,
    memory: Mutex<HashMap<String, (u64, Value)>>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn hash(key: &str) -> String {
    Sha256::digest(key.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

impl Cache {
    /// A cache under `data_dir/cache`.
    pub fn new(data_dir: PathBuf) -> Self {
        Cache { dir: data_dir.join("cache"), memory: Mutex::new(HashMap::new()) }
    }

    /// The cached value for `key` if it is younger than `ttl`, else the result of `fetch` (which
    /// is cached when it succeeds).
    pub async fn get_or_fetch<T, F>(&self, key: &str, ttl: Duration, fetch: F) -> Result<T, TvdbError>
    where
        T: Serialize + DeserializeOwned,
        F: Future<Output = Result<T, TvdbError>>,
    {
        let h = hash(key);
        let t = now();
        let hit = self.memory.lock().unwrap().get(&h).filter(|(exp, _)| *exp > t).map(|(_, v)| v.clone());
        if let Some(v) = hit.and_then(|v| serde_json::from_value(v).ok()) {
            return Ok(v);
        }
        let path = self.dir.join(format!("{h}.json"));
        if let Ok(raw) = tokio::fs::read(&path).await
            && let Ok(stored) = serde_json::from_slice::<Value>(&raw)
            && let Some(exp) = stored["expires"].as_u64().filter(|exp| *exp > t)
            && let Ok(v) = serde_json::from_value::<T>(stored["value"].clone())
        {
            self.memory.lock().unwrap().insert(h, (exp, stored["value"].clone()));
            return Ok(v);
        }
        let value = fetch.await?;
        let exp = t + ttl.as_secs();
        if let Ok(json_value) = serde_json::to_value(&value) {
            self.memory.lock().unwrap().insert(h, (exp, json_value.clone()));
            if tokio::fs::create_dir_all(&self.dir).await.is_ok() {
                let stored = json!({ "expires": exp, "value": json_value });
                let _ = tokio::fs::write(&path, stored.to_string()).await;
            }
        }
        Ok(value)
    }

    /// Forgets everything, in memory and on disk.
    pub async fn purge(&self) {
        self.memory.lock().unwrap().clear();
        let _ = tokio::fs::remove_dir_all(&self.dir).await;
    }
}
