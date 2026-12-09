//! The plugin on an in-process harness, initialized against the fake TheTVDB.
#![allow(dead_code)]

use jellyfin_rust_plugin_tvdb::plugin::TvdbPlugin;
use jf_plugin_sdk::testing::{harness, Harness};
use jf_plugin_sdk::*;
use serde_json::{json, Value};

use super::{FakeTvdb, API_KEY};

pub fn temp_dir(name: &str) -> std::path::PathBuf {
    // The clock can repeat between parallel tests, so a counter keeps names apart.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "jf-tvdb-{name}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The plugin initialized with the fake's URL, a key, `extra` settings and `language`.
pub async fn start(fake: &FakeTvdb, extra: Value, language: &str) -> Harness {
    let h = harness(TvdbPlugin::default());
    let mut settings = json!({ "apiKey": API_KEY, "apiBaseUrl": fake.base_url() });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        settings[k] = v;
    }
    let init: InitializeResult = h
        .client
        .request(
            methods::INITIALIZE,
            json!({
                "protocolVersion": 1, "settings": settings, "metadataLanguage": language,
                "metadataCountry": "US", "dataDir": temp_dir("plugin")
            }),
            None,
        )
        .await
        .unwrap();
    assert!(init.ready, "{init:?}");
    h
}

pub async fn get(h: &Harness, kind: &str, lookup: Value) -> Option<ItemMetadata> {
    let r: GetResult = h
        .client
        .request(methods::METADATA_GET, json!({ "kind": kind, "lookup": lookup, "language": "" }), None)
        .await
        .unwrap();
    r.item
}

pub async fn search(h: &Harness, kind: &str, name: &str, year: Option<i32>, ids: Value) -> Vec<RemoteSearchResult> {
    h.client
        .request(methods::METADATA_SEARCH, json!({ "kind": kind, "name": name, "year": year, "providerIds": ids }), None)
        .await
        .unwrap()
}
