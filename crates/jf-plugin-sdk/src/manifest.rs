//! `plugin.json`: what a plugin is, what it provides, and the settings form the dashboard draws
//! for it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::protocol::{Capability, ItemKind, PROTOCOL_VERSION};

/// The manifest schema version this crate reads.
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    #[serde(default = "default_manifest_version")]
    pub manifest_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub license: String,
    /// The executable, relative to the plugin's folder.
    pub entry: String,
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    /// An image in the plugin's folder, served as the plugin's logo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    /// The name shown in provider lists; defaults to `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    #[serde(default)]
    pub provider_ids: Vec<ProviderIdDecl>,
    #[serde(default)]
    pub kinds: Vec<ItemKind>,
    #[serde(default)]
    pub display_orders: Vec<DisplayOrderDecl>,
    #[serde(default)]
    pub external_urls: Vec<ExternalUrlDecl>,
    #[serde(default)]
    pub tasks: Vec<TaskDecl>,
    #[serde(default)]
    pub settings: Vec<SettingField>,
}

fn default_manifest_version() -> u32 {
    MANIFEST_VERSION
}

fn default_protocol() -> u32 {
    PROTOCOL_VERSION
}

/// A provider id key the plugin understands, such as `Tvdb`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderIdDecl {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub kinds: Vec<ItemKind>,
}

/// An episode display order the plugin supports, such as `dvd`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayOrderDecl {
    pub id: String,
    pub name: String,
}

/// A link template for an item kind. Placeholders are provider id keys, `displayOrder`,
/// `indexNumber`, `parentIndexNumber` and `series.<Key>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalUrlDecl {
    pub kind: ItemKind,
    pub name: String,
    pub template: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDecl {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_interval_hours: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum SettingType {
    #[default]
    Text,
    /// A password-like value. The server never sends it back to the browser.
    Secret,
    Number,
    Boolean,
    Select,
    Multiselect,
    /// An ordered list of strings.
    List,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SettingField {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub field_type: SettingType,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default)]
    pub integer: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<SelectOption>,
    /// Not shown in the dashboard (for example a test-only base URL).
    #[serde(default)]
    pub hidden: bool,
}

/// Whether `s` is a GUID such as `9b5694ab-0c49-48cb-aab5-700828a1e5ce`.
pub fn is_guid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, len)| {
            g.len() == len && g.chars().all(|c| c.is_ascii_hexdigit())
        })
}

impl Manifest {
    /// Parses `plugin.json`. Unknown fields are ignored.
    pub fn parse(json: &str) -> Result<Manifest, String> {
        serde_json::from_str(json).map_err(|e| e.to_string())
    }

    /// The name shown in provider lists.
    pub fn provider_display_name(&self) -> &str {
        self.provider_name.as_deref().unwrap_or(&self.name)
    }

    /// Problems that keep the plugin from running, as sentences for an admin.
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if !is_guid(&self.id) {
            problems.push(format!("id {:?} is not a GUID", self.id));
        }
        if self.manifest_version != MANIFEST_VERSION {
            problems.push(format!(
                "manifestVersion {} is not supported (expected {MANIFEST_VERSION})",
                self.manifest_version
            ));
        }
        if self.protocol != PROTOCOL_VERSION {
            problems.push(format!(
                "protocol {} is not supported (expected {PROTOCOL_VERSION})",
                self.protocol
            ));
        }
        if self.name.trim().is_empty() {
            problems.push("name is empty".into());
        }
        if self.version.trim().is_empty() {
            problems.push("version is empty".into());
        }
        let entry = Path::new(&self.entry);
        if self.entry.trim().is_empty()
            || entry.is_absolute()
            || entry.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            problems.push(format!("entry {:?} must be a path inside the plugin folder", self.entry));
        }
        let mut keys = BTreeSet::new();
        for f in &self.settings {
            if !keys.insert(f.key.as_str()) {
                problems.push(format!("setting {:?} is declared twice", f.key));
            }
            if matches!(f.field_type, SettingType::Select | SettingType::Multiselect)
                && f.options.is_empty()
            {
                problems.push(format!("setting {:?} has no options", f.key));
            }
        }
        let id_keys: BTreeSet<&str> = self.provider_ids.iter().map(|p| p.key.as_str()).collect();
        for u in &self.external_urls {
            for name in placeholders(&u.template) {
                let known = match name.strip_prefix("series.") {
                    Some(rest) => id_keys.contains(rest) || is_builtin_id_key(rest),
                    None => {
                        id_keys.contains(name)
                            || is_builtin_id_key(name)
                            || matches!(name, "displayOrder" | "indexNumber" | "parentIndexNumber")
                    }
                };
                if !known {
                    problems.push(format!(
                        "external URL template {:?} uses unknown placeholder {{{name}}}",
                        u.template
                    ));
                }
            }
        }
        problems
    }
}

/// Provider id keys every server knows.
fn is_builtin_id_key(key: &str) -> bool {
    matches!(key, "Imdb" | "Tmdb" | "Tvdb" | "TvMaze" | "Zap2It")
}

fn placeholders(template: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start + 1..].find('}') else { break };
        out.push(&rest[start + 1..start + 1 + len]);
        rest = &rest[start + 1 + len + 1..];
    }
    out
}

/// Fills `template`'s placeholders from `values`, percent-encoding each value. `None` when a
/// placeholder has no value.
pub fn render_external_url(template: &str, values: &BTreeMap<String, String>) -> Option<String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let len = rest[start + 1..].find('}')?;
        let name = &rest[start + 1..start + 1 + len];
        let value = values.get(name).filter(|v| !v.is_empty())?;
        out.push_str(&percent_encode(value));
        rest = &rest[start + 1 + len + 1..];
    }
    out.push_str(rest);
    Some(out)
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const TVDB_LIKE: &str = r#"{
      "manifestVersion": 1,
      "id": "9b5694ab-0c49-48cb-aab5-700828a1e5ce",
      "name": "TheTVDB",
      "version": "1.0.0",
      "description": "Metadata from TheTVDB.",
      "author": "jellyfin-rust contributors",
      "license": "GPL-3.0-only",
      "entry": "jellyfin-rust-plugin-tvdb",
      "protocol": 1,
      "image": "logo.png",
      "capabilities": ["metadata", "images", "episodeList", "tasks"],
      "providerName": "TheTVDB",
      "providerIds": [
        { "key": "Tvdb", "name": "TheTVDB", "kinds": ["Series", "Season", "Episode", "Movie", "Person"] },
        { "key": "TvdbSlug", "name": "TheTVDB slug", "kinds": ["Series", "Movie"] }
      ],
      "kinds": ["Series", "Season", "Episode", "Movie", "Person"],
      "displayOrders": [{ "id": "official", "name": "Aired" }, { "id": "dvd", "name": "DVD" }],
      "externalUrls": [
        { "kind": "Series", "name": "TheTVDB", "template": "https://www.thetvdb.com/series/{TvdbSlug}" },
        { "kind": "Season", "name": "TheTVDB", "template": "https://www.thetvdb.com/series/{series.TvdbSlug}/seasons/{displayOrder}/{indexNumber}" }
      ],
      "tasks": [{ "key": "PurgeCache", "name": "Purge cache", "description": "Purges the cache." }],
      "settings": [
        { "key": "apiKey", "label": "API key", "type": "secret", "required": true },
        { "key": "cacheDurationInHours", "label": "Cache hours", "type": "number", "min": 1, "default": 1, "integer": true },
        { "key": "originalTitle", "label": "Original title", "type": "boolean", "default": true },
        { "key": "order", "label": "Order", "type": "select", "options": [{"value": "a", "label": "A"}] }
      ],
      "someFutureField": 42
    }"#;

    #[test]
    fn tvdb_like_manifest_is_valid() {
        let m = Manifest::parse(TVDB_LIKE).unwrap();
        assert_eq!(m.name, "TheTVDB");
        assert_eq!(m.capabilities.len(), 4);
        assert_eq!(m.settings[1].field_type, SettingType::Number);
        assert_eq!(m.validate(), Vec::<String>::new());
    }

    #[test]
    fn rejects_non_guid_id_and_parent_entry() {
        let mut m = Manifest::parse(TVDB_LIKE).unwrap();
        m.id = "tvdb".into();
        m.entry = "../x".into();
        let problems = m.validate();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("id")));
        assert!(problems.iter().any(|p| p.contains("entry")));
    }

    #[test]
    fn rejects_absolute_entry_and_wrong_versions() {
        let mut m = Manifest::parse(TVDB_LIKE).unwrap();
        m.entry = "/bin/sh".into();
        m.protocol = 2;
        m.manifest_version = 3;
        assert_eq!(m.validate().len(), 3);
    }

    #[test]
    fn rejects_duplicate_keys_and_select_without_options() {
        let mut m = Manifest::parse(TVDB_LIKE).unwrap();
        m.settings[1].key = "apiKey".into();
        m.settings[3].options.clear();
        assert_eq!(m.validate().len(), 2);
    }

    #[test]
    fn rejects_unknown_url_placeholder() {
        let mut m = Manifest::parse(TVDB_LIKE).unwrap();
        m.external_urls[0].template = "https://x/{Nope}".into();
        let problems = m.validate();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("Nope"));
    }

    #[test]
    fn render_external_url_needs_every_placeholder() {
        let tpl = "https://www.thetvdb.com/series/{TvdbSlug}";
        let mut values = BTreeMap::new();
        values.insert("Tvdb".to_string(), "1".to_string());
        assert_eq!(render_external_url(tpl, &values), None);
        values.insert("TvdbSlug".to_string(), "a b".to_string());
        assert_eq!(
            render_external_url(tpl, &values).as_deref(),
            Some("https://www.thetvdb.com/series/a%20b")
        );
    }

    #[test]
    fn a_manifest_without_an_id_does_not_parse() {
        assert!(Manifest::parse(r#"{"name": "x", "version": "1", "entry": "x"}"#).is_err());
    }
}
