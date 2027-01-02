//! plugin.json is a valid manifest that declares what the plugin implements.

use jf_plugin_sdk::manifest::Manifest;
use jf_plugin_sdk::{Capability, ItemKind};

#[test]
fn manifest_is_valid() {
    let raw = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/plugin.json")).unwrap();
    let m = Manifest::parse(&raw).unwrap();
    assert!(m.validate().is_empty(), "{:?}", m.validate());
    assert_eq!(m.id, "9b5694ab-0c49-48cb-aab5-700828a1e5ce");
    assert_eq!(m.entry, env!("CARGO_PKG_NAME"));
    assert_eq!(m.capabilities, [Capability::Metadata, Capability::Images, Capability::EpisodeList, Capability::Tasks]);
    assert!(m.kinds.contains(&ItemKind::Person));
    let orders: Vec<&str> = m.display_orders.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(orders, ["official", "dvd", "absolute", "alternate", "regional", "altdvd", "alttwo"]);
    let api_key = m.settings.iter().find(|s| s.key == "apiKey").unwrap();
    assert!(api_key.required);
    assert!(m.settings.iter().find(|s| s.key == "apiBaseUrl").unwrap().hidden);
    // The settings struct reads every declared default the same way.
    let defaults: serde_json::Map<String, serde_json::Value> =
        m.settings.iter().filter_map(|s| s.default.clone().map(|d| (s.key.clone(), d))).collect();
    let from_manifest = jellyfin_rust_plugin_tvdb::settings::Settings::from_value(&serde_json::Value::Object(defaults));
    assert_eq!(from_manifest, jellyfin_rust_plugin_tvdb::settings::Settings::default());
}
