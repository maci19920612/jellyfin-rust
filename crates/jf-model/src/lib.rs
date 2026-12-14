mod rating;
pub use rating::parental_rating_value;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 10,000,000 ticks per second (matches .NET `TimeSpan.TicksPerSecond` used by Jellyfin).
pub const TICKS_PER_SECOND: i64 = 10_000_000;

/// Normalize a Jellyfin GUID string (strip hyphens, lowercase 32-char hex).
pub fn normalize_id(raw: &str) -> String {
    raw.chars()
        .filter(|c| *c != '-')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Generate a new Jellyfin-style 32-char lowercase hex UUID.
pub fn new_id() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Compute Jellyfin sort name (lowercased, stripping leading English articles "the ", "a ", "an ").
pub fn make_sort_name(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    for prefix in ["the ", "a ", "an "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return rest.trim().to_string();
        }
    }
    lower
}

/// Deterministic FNV-1a 64-bit hash for Jellyfin ImageTags / ETags.
pub fn stable_tag_hash(s: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct MediaStreamInfo {
    pub codec: Option<String>,
    #[serde(rename = "Type")]
    pub stream_type: String, // "Video", "Audio", "Subtitle", "EmbeddedImage"
    pub index: i32,
    pub language: Option<String>,
    pub title: Option<String>,
    pub display_title: Option<String>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub bit_rate: Option<i64>,
    pub channels: Option<i32>,
    pub sample_rate: Option<i32>,
    pub is_default: bool,
    pub is_forced: bool,
    pub is_external: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct ChapterInfo {
    pub start_position_ticks: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct MediaSegmentDto {
    pub id: String,
    pub item_id: String,
    #[serde(rename = "Type")]
    pub segment_type: String, // Intro, Outro, Recap, Preview, Commercial
    pub start_ticks: i64,
    pub end_ticks: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_hyphenated_and_uppercase_guids() {
        assert_eq!(
            normalize_id("11111111-2222-3333-4444-555555555555"),
            "11111111222233334444555555555555"
        );
        assert_eq!(normalize_id("ABCDEF-0123"), "abcdef0123");
    }

    #[test]
    fn sort_name_strips_leading_articles() {
        assert_eq!(make_sort_name("The Boys"), "boys");
        assert_eq!(make_sort_name("A Clockwork Orange"), "clockwork orange");
        assert_eq!(make_sort_name("An American Werewolf"), "american werewolf");
        assert_eq!(make_sort_name("Inception"), "inception");
    }

    #[test]
    fn stable_tag_hash_is_deterministic() {
        assert_eq!(stable_tag_hash("poster.jpg"), stable_tag_hash("poster.jpg"));
        assert_ne!(stable_tag_hash("poster.jpg"), stable_tag_hash("fanart.jpg"));
    }
}
