#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct PublicSystemInfo {
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub startup_wizard_completed: bool,
    #[serde(default)]
    pub setup_token_required: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct SystemInfo {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub build_commit: String,
    #[serde(default)]
    pub build_dirty: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct UserPolicy {
    #[serde(default)]
    pub is_administrator: bool,
    #[serde(default)]
    pub is_disabled: bool,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub enable_all_folders: bool,
    #[serde(default)]
    pub enabled_folders: Vec<String>,
    #[serde(default)]
    pub max_parental_rating: Option<i32>,
}

/// Body for `POST /Users/{id}/Policy` carrying only the library access and
/// parental rating fields. `None` rating is sent as JSON null (unrestricted).
pub fn policy_update_body(p: &UserPolicy) -> serde_json::Value {
    serde_json::json!({
        "EnableAllFolders": p.enable_all_folders,
        "EnabledFolders": p.enabled_folders,
        "MaxParentalRating": p.max_parental_rating,
    })
}

/// Keep only `enabled` ids that match a current library (normalized compare),
/// so ids of deleted libraries are not sent back to the server.
pub fn retain_known_folders(enabled: &[String], library_ids: &[String]) -> Vec<String> {
    let known: Vec<String> = library_ids.iter().map(|i| normalize_library_id(i)).collect();
    enabled
        .iter()
        .map(|i| normalize_library_id(i))
        .filter(|i| known.contains(i))
        .collect()
}

/// Library ids are stored lowercase without dashes; compare them that way.
pub fn normalize_library_id(id: &str) -> String {
    id.chars().filter(|c| *c != '-').collect::<String>().to_lowercase()
}

#[derive(Debug, Clone, Deserialize, Serialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct UserDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub policy: UserPolicy,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AuthResult {
    pub user: UserDto,
    pub access_token: String,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct UserItemDataDto {
    #[serde(default)]
    pub playback_position_ticks: i64,
    #[serde(default)]
    pub play_count: i64,
    #[serde(default)]
    pub is_favorite: bool,
    #[serde(default)]
    pub played: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct MediaStreamDto {
    pub index: i32,
    #[serde(rename = "Type")]
    pub stream_type: String,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub display_title: Option<String>,
    #[serde(default)]
    pub width: Option<i32>,
    #[serde(default)]
    pub height: Option<i32>,
    #[serde(default)]
    pub channels: Option<i32>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_forced: bool,
    #[serde(default)]
    pub is_external: bool,
    #[serde(default)]
    pub delivery_url: Option<String>,
}

impl MediaStreamDto {
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.is_forced {
            parts.push("Forced".to_string());
        }
        if let Some(l) = &self.language
            && !l.trim().is_empty()
        {
            parts.push(lang_display(l));
        }
        if let Some(t) = &self.title
            && !t.trim().is_empty()
            && !parts.iter().any(|p| p.eq_ignore_ascii_case(t))
        {
            parts.push(t.trim().to_string());
        }
        if let Some(c) = &self.codec
            && !c.trim().is_empty()
        {
            let codec_lbl = match c.to_ascii_lowercase().as_str() {
                "eac3" => "Dolby Digital+".to_string(),
                "ac3" => "Dolby Digital".to_string(),
                "subrip" | "srt" => "SUBRIP".to_string(),
                other => other.to_uppercase(),
            };
            parts.push(codec_lbl);
        }
        if let Some(ch) = self.channels {
            let ch_lbl = match ch {
                6 => "5.1".to_string(),
                8 => "7.1".to_string(),
                2 => "Stereo".to_string(),
                1 => "Mono".to_string(),
                n => format!("{n}ch"),
            };
            parts.push(ch_lbl);
        }
        if self.is_default {
            parts.push("Default".to_string());
        }
        if !parts.is_empty() {
            parts.join(" - ")
        } else if let Some(d) = &self.display_title
            && !d.trim().is_empty()
        {
            d.clone()
        } else {
            format!("Track {}", self.index)
        }
    }
}

fn lang_display(code: &str) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "eng" | "en" => "English".to_string(),
        "hun" | "hu" => "Hungarian".to_string(),
        "ger" | "deu" | "de" => "German".to_string(),
        "fre" | "fra" | "fr" => "French".to_string(),
        "spa" | "es" => "Spanish".to_string(),
        "ita" | "it" => "Italian".to_string(),
        "por" | "pt" => "Portuguese".to_string(),
        "rus" | "ru" => "Russian".to_string(),
        "jpn" | "ja" => "Japanese".to_string(),
        "kor" | "ko" => "Korean".to_string(),
        "chi" | "zho" | "zh" => "Chinese".to_string(),
        "ara" | "ar" => "Arabic".to_string(),
        "pol" | "pl" => "Polish".to_string(),
        "dut" | "nld" | "nl" => "Dutch".to_string(),
        "swe" | "sv" => "Swedish".to_string(),
        "nor" | "nob" | "no" => "Norwegian".to_string(),
        "dan" | "da" => "Danish".to_string(),
        "fin" | "fi" => "Finnish".to_string(),
        "cze" | "ces" | "cs" => "Czech".to_string(),
        "tur" | "tr" => "Turkish".to_string(),
        "ukr" | "uk" => "Ukrainian".to_string(),
        "gre" | "ell" | "el" => "Greek".to_string(),
        "heb" | "he" => "Hebrew".to_string(),
        "hin" | "hi" => "Hindi".to_string(),
        "rum" | "ron" | "ro" => "Romanian".to_string(),
        "tha" | "th" => "Thai".to_string(),
        "vie" | "vi" => "Vietnamese".to_string(),
        "ind" | "id" => "Indonesian".to_string(),
        "may" | "msa" | "ms" => "Malay".to_string(),
        "fil" | "tl" => "Filipino".to_string(),
        "tam" | "ta" => "Tamil".to_string(),
        "tel" | "te" => "Telugu".to_string(),
        "kan" | "kn" => "Kannada".to_string(),
        "mal" | "ml" => "Malayalam".to_string(),
        other => other.to_uppercase(),
    }
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct MediaSourceDto {
    pub id: String,
    #[serde(default)]
    pub container: Option<String>,
    #[serde(default)]
    pub run_time_ticks: Option<i64>,
    #[serde(default)]
    pub media_streams: Vec<MediaStreamDto>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackInfoResponse {
    #[serde(default)]
    pub media_sources: Vec<MediaSourceDto>,
    #[serde(default)]
    pub play_session_id: Option<String>,
}

/// The last stream a transcode limit refused the user, from `GET /Videos/TranscodeLimits`.
#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct TranscodeRefusalDto {
    /// The limit's setting, such as `max_transcodes_per_user`.
    pub limit: String,
    pub max: u32,
    pub seconds_ago: f64,
}

/// The parts of `GET /Videos/TranscodeLimits` the player reads.
#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct TranscodeLimitsDto {
    #[serde(default)]
    pub last_refusal: Option<TranscodeRefusalDto>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct PersonDto {
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(rename = "Type", default)]
    pub person_type: String,
    #[serde(default)]
    pub image_url: Option<String>,
    /// The person's id, when the server linked the cast to people.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub primary_image_tag: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct BaseItemDto {
    pub id: String,
    pub name: String,
    /// Whether the item is locked against rescans and refreshes (single-item responses only).
    #[serde(default)]
    pub lock_data: Option<bool>,
    #[serde(rename = "Type", default)]
    pub item_type: String,
    #[serde(default)]
    pub collection_type: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default)]
    pub production_year: Option<i32>,
    #[serde(default)]
    pub community_rating: Option<f64>,
    #[serde(default)]
    pub official_rating: Option<String>,
    #[serde(default)]
    pub run_time_ticks: Option<i64>,
    #[serde(default)]
    pub index_number: Option<i32>,
    #[serde(default)]
    pub parent_index_number: Option<i32>,
    #[serde(default)]
    pub series_id: Option<String>,
    #[serde(default)]
    pub series_name: Option<String>,
    #[serde(default)]
    pub season_id: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub container: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub studios: Vec<String>,
    #[serde(default)]
    pub people: Vec<PersonDto>,
    #[serde(default)]
    pub image_tags: HashMap<String, String>,
    #[serde(default)]
    pub backdrop_image_tags: Vec<String>,
    #[serde(default)]
    pub media_streams: Vec<MediaStreamDto>,
    #[serde(default)]
    pub user_data: Option<UserItemDataDto>,
    #[serde(default)]
    pub child_count: Option<i64>,
    #[serde(default)]
    pub provider_ids: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub external_urls: Vec<ExternalUrlDto>,
    /// `FileSystem`, or `Virtual` for a missing season or episode.
    #[serde(default)]
    pub location_type: Option<String>,
    #[serde(default)]
    pub display_order: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub air_days: Vec<String>,
    #[serde(default)]
    pub air_time: Option<String>,
    #[serde(default)]
    pub end_date: Option<String>,
    /// A person's birth date; an item's premiere.
    #[serde(default)]
    pub premiere_date: Option<String>,
    /// A person's birthplace.
    #[serde(default)]
    pub production_locations: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub is_missing: bool,
    /// The video's trickplay sheets: `{mediaSourceId: {width: info}}`.
    #[serde(default)]
    pub trickplay: Option<HashMap<String, HashMap<String, TrickplayInfoDto>>>,
}

/// Whether the item has a file to play: missing-episode placeholders (`LocationType: Virtual`,
/// `IsMissing`) do not.
pub fn is_playable(item: &BaseItemDto) -> bool {
    !item.is_missing && item.location_type.as_deref() != Some("Virtual")
}

/// What the metadata editor offers for an item (`GET /Items/{id}/MetadataEditor`).
#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct MetadataEditorInfo {
    #[serde(default)]
    pub external_id_infos: Vec<ExternalIdInfo>,
    #[serde(default)]
    pub display_orders: Vec<DisplayOrderInfo>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct ExternalIdInfo {
    pub name: String,
    pub key: String,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct DisplayOrderInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub provider: String,
}

/// One provider id field of the metadata editor.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderIdRow {
    pub key: String,
    pub name: String,
    pub value: String,
}

/// The editor's provider id fields, filled with the item's current ids.
pub fn provider_id_rows(
    info: &MetadataEditorInfo,
    current: &std::collections::BTreeMap<String, String>,
) -> Vec<ProviderIdRow> {
    info.external_id_infos
        .iter()
        .map(|i| ProviderIdRow {
            key: i.key.clone(),
            name: i.name.clone(),
            value: current.get(&i.key).cloned().unwrap_or_default(),
        })
        .collect()
}

/// The `ProviderIds` to save: the server replaces the whole set, so ids the editor does not show
/// are sent back unchanged; cleared fields are left out.
pub fn provider_ids_payload(
    current: &std::collections::BTreeMap<String, String>,
    rows: &[ProviderIdRow],
) -> std::collections::BTreeMap<String, String> {
    let mut out = current.clone();
    for row in rows {
        let value = row.value.trim();
        if value.is_empty() {
            out.remove(&row.key);
        } else {
            out.insert(row.key.clone(), value.to_owned());
        }
    }
    out
}

/// A match from a provider's search (Identify).
#[derive(Debug, Clone, Deserialize, serde::Serialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct RemoteSearchResult {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production_year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub premiere_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default)]
    pub provider_ids: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub search_provider_name: String,
}

/// An image a provider offers (image picker).
#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct RemoteImageInfo {
    #[serde(default)]
    pub provider_name: String,
    pub url: String,
    #[serde(rename = "Type", default)]
    pub image_type: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct RemoteImagesResult {
    #[serde(default)]
    pub images: Vec<RemoteImageInfo>,
    #[serde(default)]
    pub providers: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct ImageProviderInfo {
    pub name: String,
    #[serde(default)]
    pub supported_images: Vec<String>,
}

/// A link to the item on another site.
#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct ExternalUrlDto {
    pub name: String,
    pub url: String,
}

impl BaseItemDto {
    pub fn progress_pct(&self) -> f64 {
        let Some(rt) = self.run_time_ticks else {
            return 0.0;
        };
        if rt <= 0 {
            return 0.0;
        }
        let pos = self
            .user_data
            .as_ref()
            .map(|u| u.playback_position_ticks)
            .unwrap_or(0);
        ((pos as f64 / rt as f64) * 100.0).clamp(0.0, 100.0)
    }

    pub fn runtime_minutes_label(&self) -> Option<String> {
        let rt = self.run_time_ticks?;
        let mins = rt / 600_000_000;
        if mins <= 0 {
            return None;
        }
        if mins >= 60 {
            Some(format!("{}h {}m", mins / 60, mins % 60))
        } else {
            Some(format!("{mins}m"))
        }
    }

    pub fn episode_code(&self) -> Option<String> {
        match (self.parent_index_number, self.index_number) {
            (Some(s), Some(e)) => Some(format!("S{s}:E{e}")),
            (None, Some(e)) => Some(format!("E{e}")),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct QueryResult<T> {
    #[serde(default)]
    pub items: Vec<T>,
    #[serde(default)]
    pub total_record_count: i64,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct MediaSegmentDto {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub item_id: String,
    #[serde(rename = "Type", default)]
    pub segment_type: String,
    #[serde(default)]
    pub start_ticks: i64,
    #[serde(default)]
    pub end_ticks: i64,
}

impl MediaSegmentDto {
    pub fn start_secs(&self) -> f64 {
        (self.start_ticks as f64 / 10_000_000.0).max(0.0)
    }

    pub fn end_secs(&self) -> f64 {
        (self.end_ticks as f64 / 10_000_000.0).max(0.0)
    }
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct VirtualFolderDto {
    pub name: String,
    #[serde(default)]
    pub collection_type: Option<String>,
    #[serde(default)]
    pub locations: Vec<String>,
    #[serde(default)]
    pub item_id: String,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct ScheduledTaskDto {
    pub id: String,
    pub name: String,
    pub state: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct SyncPlayGroupDto {
    pub group_id: String,
    pub group_name: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub participants: Vec<String>,
    /// Sent by the server for every group; `Participants` is empty for non-members.
    #[serde(default)]
    pub participant_count: Option<usize>,
}

impl SyncPlayGroupDto {
    /// The number of participants, also for groups the viewer isn't in. Older servers send only
    /// the list.
    pub fn participant_total(&self) -> usize {
        self.participant_count.unwrap_or(self.participants.len())
    }
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct LiveTvChannelDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub number: Option<String>,
}

/// A short-lived media token, from `POST /Items/{id}/StreamToken` or `POST /Auth/ImageToken`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct StreamTokenDto {
    pub stream_token: String,
    pub expires_in_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionAuth {
    pub token: String,
    pub user: UserDto,
    /// Token for image URLs (`stream_token=`), so they never carry the session token.
    #[serde(default)]
    pub image_token: Option<String>,
    /// When `image_token` was fetched, in milliseconds since the Unix epoch.
    #[serde(default)]
    pub image_token_fetched_at: Option<f64>,
}

/// A plugin as `/Plugins` lists it (Jellyfin's `PluginInfo` plus admin details).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PluginInfo {
    pub name: String,
    pub version: String,
    pub id: String,
    #[serde(default)]
    pub description: String,
    pub status: String,
    #[serde(default)]
    pub can_uninstall: bool,
    #[serde(default)]
    pub has_image: bool,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub ready: Option<bool>,
    #[serde(default)]
    pub status_message: Option<String>,
    #[serde(default)]
    pub stderr_tail: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSelectOption {
    pub value: String,
    pub label: String,
}

/// One setting of a plugin's manifest (mirrors the server's schema).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSettingField {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub field_type: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub integer: bool,
    #[serde(default)]
    pub options: Vec<PluginSelectOption>,
    #[serde(default)]
    pub hidden: bool,
}

/// The parts of a plugin manifest the dashboard uses.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifestView {
    pub name: String,
    #[serde(default)]
    pub settings: Vec<PluginSettingField>,
}

#[cfg(test)]
mod tests {
    use super::SyncPlayGroupDto;

    #[test]
    fn syncplay_group_count_survives_hidden_participants() {
        let hidden: SyncPlayGroupDto = serde_json::from_str(
            r#"{"GroupId":"g","GroupName":"n","Participants":[],"ParticipantCount":3}"#,
        )
        .unwrap();
        assert_eq!(hidden.participant_total(), 3);
        let old: SyncPlayGroupDto = serde_json::from_str(
            r#"{"GroupId":"g","GroupName":"n","Participants":["a","b"]}"#,
        )
        .unwrap();
        assert_eq!(old.participant_total(), 2);
    }

    use super::*;

    #[test]
    fn virtual_episode_is_not_playable() {
        let real = BaseItemDto { id: "e1".into(), item_type: "Episode".into(), location_type: Some("FileSystem".into()), ..Default::default() };
        assert!(is_playable(&real));
        assert!(is_playable(&BaseItemDto { id: "e0".into(), ..Default::default() }), "older servers send no LocationType");
        let missing = BaseItemDto { location_type: Some("Virtual".into()), is_missing: true, ..real.clone() };
        assert!(!is_playable(&missing));
        assert!(!is_playable(&BaseItemDto { location_type: Some("Virtual".into()), ..real.clone() }));
        assert!(!is_playable(&BaseItemDto { is_missing: true, ..real }));
    }

    #[test]
    fn metadata_editor_rows_and_payload() {
        let info: MetadataEditorInfo = serde_json::from_value(serde_json::json!({
            "ExternalIdInfos": [
                { "Name": "IMDb", "Key": "Imdb", "Type": "Series" },
                { "Name": "TheTVDB", "Key": "Tvdb", "Type": "Series" }
            ],
            "DisplayOrders": [ { "Id": "dvd", "Name": "DVD", "Provider": "TheTVDB" } ]
        }))
        .unwrap();
        assert_eq!(info.display_orders[0].id, "dvd");
        let current: std::collections::BTreeMap<String, String> =
            [("Tvdb", "1001"), ("TvdbSlug", "synthetic-show"), ("Imdb", "tt1")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
        let mut rows = provider_id_rows(&info, &current);
        let keys: Vec<(&str, &str, &str)> = rows.iter().map(|r| (r.key.as_str(), r.name.as_str(), r.value.as_str())).collect();
        assert_eq!(keys, [("Imdb", "IMDb", "tt1"), ("Tvdb", "TheTVDB", "1001")]);
        rows[0].value = " ".into();
        rows[1].value = "2002".into();
        let payload = provider_ids_payload(&current, &rows);
        let sent: Vec<(&str, &str)> = payload.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        // Cleared ids go, edited ids change, ids the form does not show stay.
        assert_eq!(sent, [("Tvdb", "2002"), ("TvdbSlug", "synthetic-show")]);
    }

    #[test]
    fn item_parses_external_urls_and_provider_ids() {
        let item: BaseItemDto = serde_json::from_value(serde_json::json!({
            "Id": "s1", "Name": "Synthetic Show", "Type": "Series",
            "ProviderIds": { "Tvdb": "1001", "Imdb": "tt0000001" },
            "ExternalUrls": [ { "Name": "TheTVDB", "Url": "https://www.thetvdb.com/series/synthetic-show" } ],
            "LocationType": "FileSystem", "DisplayOrder": "dvd", "Status": "Ended",
            "AirDays": ["Monday"], "AirTime": "20:00", "EndDate": "2004-05-20", "Tags": ["Sitcom"]
        }))
        .unwrap();
        assert_eq!(item.provider_ids.get("Tvdb").map(String::as_str), Some("1001"));
        assert_eq!(item.external_urls[0].name, "TheTVDB");
        assert_eq!(item.external_urls[0].url, "https://www.thetvdb.com/series/synthetic-show");
        assert_eq!(item.display_order.as_deref(), Some("dvd"));
        assert_eq!(item.status.as_deref(), Some("Ended"));
        assert_eq!(item.air_days, ["Monday"]);
        assert!(!item.is_missing);
        let missing: BaseItemDto = serde_json::from_value(serde_json::json!({
            "Id": "e1", "Name": "x", "LocationType": "Virtual", "IsMissing": true
        }))
        .unwrap();
        assert!(missing.is_missing);
        assert_eq!(missing.location_type.as_deref(), Some("Virtual"));
    }

    #[test]
    fn stored_session_without_image_token_still_loads() {
        let old = r#"{"token":"session","user":{"Name":"u","Id":"1"}}"#;
        let auth: SessionAuth = serde_json::from_str(old).unwrap();
        assert_eq!(auth.token, "session");
        assert_eq!(auth.image_token, None);
        assert_eq!(auth.image_token_fetched_at, None);

        let fresh = SessionAuth {
            image_token: Some("st1.images".into()),
            image_token_fetched_at: Some(1.5e12),
            ..auth
        };
        let stored = serde_json::to_string(&fresh).unwrap();
        assert_eq!(serde_json::from_str::<SessionAuth>(&stored).unwrap(), fresh);
    }

    #[test]
    fn user_policy_parses_access_fields() {
        let p: UserPolicy = serde_json::from_str(
            r#"{"EnableAllFolders":false,"EnabledFolders":["a"],"MaxParentalRating":13}"#,
        )
        .unwrap();
        assert!(!p.enable_all_folders);
        assert_eq!(p.enabled_folders, vec!["a".to_string()]);
        assert_eq!(p.max_parental_rating, Some(13));
        let p: UserPolicy = serde_json::from_str(r#"{"MaxParentalRating":null}"#).unwrap();
        assert_eq!(p.max_parental_rating, None);
    }

    #[test]
    fn policy_update_body_has_exactly_the_access_keys() {
        let p = UserPolicy {
            enable_all_folders: false,
            enabled_folders: vec!["a".into(), "b".into()],
            max_parental_rating: Some(13),
            ..Default::default()
        };
        let v = policy_update_body(&p);
        assert_eq!(
            v,
            serde_json::json!({"EnableAllFolders":false,"EnabledFolders":["a","b"],"MaxParentalRating":13})
        );
        assert_eq!(v.as_object().unwrap().len(), 3);
    }

    #[test]
    fn policy_update_body_sends_null_when_unrestricted() {
        let v = policy_update_body(&UserPolicy { enable_all_folders: true, ..Default::default() });
        assert!(v.as_object().unwrap().contains_key("MaxParentalRating"));
        assert!(v["MaxParentalRating"].is_null());
        assert_eq!(v["EnableAllFolders"], true);
    }

    #[test]
    fn retain_known_folders_drops_deleted_libraries() {
        let enabled = vec!["AA-bb".to_string(), "gone".to_string(), "cc".to_string()];
        let libs = vec!["aabb".to_string(), "CC".to_string()];
        assert_eq!(retain_known_folders(&enabled, &libs), vec!["aabb", "cc"]);
        assert!(retain_known_folders(&enabled, &[]).is_empty());
    }

    #[test]
    fn library_ids_normalize_like_the_server() {
        assert_eq!(normalize_library_id("AB-cd-12"), "abcd12");
    }

    #[test]
    fn media_stream_label_and_item_helpers() {
        let audio = MediaStreamDto {
            index: 1,
            stream_type: "Audio".into(),
            codec: Some("eac3".into()),
            language: Some("eng".into()),
            channels: Some(6),
            is_default: true,
            ..Default::default()
        };
        assert_eq!(audio.label(), "English - Dolby Digital+ - 5.1 - Default");

        let sub = MediaStreamDto {
            index: 18,
            stream_type: "Subtitle".into(),
            codec: Some("subrip".into()),
            language: Some("hun".into()),
            is_forced: true,
            ..Default::default()
        };
        assert_eq!(sub.label(), "Forced - Hungarian - SUBRIP");

        let ep = BaseItemDto {
            id: "ep1".into(),
            name: "One-Shots".into(),
            item_type: "Episode".into(),
            parent_index_number: Some(5),
            index_number: Some(5),
            run_time_ticks: Some(36_000_000_000),
            user_data: Some(UserItemDataDto {
                playback_position_ticks: 9_000_000_000,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(ep.episode_code().as_deref(), Some("S5:E5"));
        assert!((ep.progress_pct() - 25.0).abs() < 0.01);
        assert_eq!(ep.runtime_minutes_label().as_deref(), Some("1h 0m"));
    }
}

/// One width of a video's trickplay sheets (`BaseItemDto.Trickplay`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct TrickplayInfoDto {
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub thumbnail_count: u32,
    /// Milliseconds between two frames.
    pub interval: u32,
    pub bandwidth: u32,
}
