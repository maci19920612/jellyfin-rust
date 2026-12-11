//! The plugin's settings, as declared in plugin.json.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

pub const DEFAULT_API_BASE_URL: &str = "https://api4.thetvdb.com/v4";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub api_key: String,
    pub subscriber_pin: String,
    #[serde(deserialize_with = "count")]
    pub cache_duration_in_hours: u64,
    #[serde(deserialize_with = "count")]
    pub cache_duration_in_days: u64,
    pub fallback_languages: Vec<String>,
    pub fallback_to_original_language: bool,
    pub original_title: bool,
    pub import_season_name: bool,
    pub include_original_country_in_tags: bool,
    pub include_missing_specials: bool,
    pub remove_all_missing_episodes_on_refresh: bool,
    #[serde(deserialize_with = "count")]
    pub metadata_update_in_hours: u64,
    pub update_series_scheduled_task: bool,
    pub update_season_scheduled_task: bool,
    pub update_episode_scheduled_task: bool,
    pub update_movie_scheduled_task: bool,
    pub update_person_scheduled_task: bool,
    pub api_base_url: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            api_key: String::new(),
            subscriber_pin: String::new(),
            cache_duration_in_hours: 1,
            cache_duration_in_days: 7,
            fallback_languages: Vec::new(),
            fallback_to_original_language: false,
            original_title: true,
            import_season_name: false,
            include_original_country_in_tags: false,
            include_missing_specials: true,
            remove_all_missing_episodes_on_refresh: false,
            metadata_update_in_hours: 2,
            update_series_scheduled_task: false,
            update_season_scheduled_task: false,
            update_episode_scheduled_task: false,
            update_movie_scheduled_task: false,
            update_person_scheduled_task: false,
            api_base_url: DEFAULT_API_BASE_URL.to_owned(),
        }
    }
}

/// A whole number of at least 1, from a JSON number (integer or float).
fn count<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let v = Option::<f64>::deserialize(d)?.unwrap_or(1.0);
    Ok(v.max(1.0).round() as u64)
}

impl Settings {
    /// Reads the settings the server sends; missing or unreadable values get their defaults.
    pub fn from_value(v: &Value) -> Settings {
        let mut s: Settings = serde_json::from_value(v.clone()).unwrap_or_default();
        s.api_key = s.api_key.trim().to_owned();
        s.subscriber_pin = s.subscriber_pin.trim().to_owned();
        if s.api_base_url.trim().is_empty() {
            s.api_base_url = DEFAULT_API_BASE_URL.to_owned();
        }
        s.api_base_url = s.api_base_url.trim().trim_end_matches('/').to_owned();
        s.fallback_languages = s
            .fallback_languages
            .iter()
            .map(|l| l.trim().to_lowercase())
            .filter(|l| !l.is_empty())
            .collect();
        s
    }

    pub fn pin(&self) -> Option<String> {
        (!self.subscriber_pin.is_empty()).then(|| self.subscriber_pin.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_and_lenient_numbers() {
        let s = Settings::from_value(&json!({}));
        assert_eq!(s, Settings::default());
        let s = Settings::from_value(&json!({
            "apiKey": " k ", "cacheDurationInHours": 3.0, "cacheDurationInDays": 0,
            "fallbackLanguages": [" HU ", "", "en"], "apiBaseUrl": "http://x/v4/", "originalTitle": false
        }));
        assert_eq!(s.api_key, "k");
        assert_eq!(s.cache_duration_in_hours, 3);
        assert_eq!(s.cache_duration_in_days, 1);
        assert_eq!(s.fallback_languages, ["hu", "en"]);
        assert_eq!(s.api_base_url, "http://x/v4");
        assert!(!s.original_title);
        assert!(s.include_missing_specials);
    }
}
