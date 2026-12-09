use jf_model::{ChapterInfo, MediaStreamInfo};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct UserRow {
    pub id: String,
    pub name: String,
    pub password_hash: String,
    pub is_admin: bool,
    pub is_disabled: bool,
    pub is_hidden: bool,
    pub enable_all_folders: bool,
    /// JSON array of library ids (only meaningful when `enable_all_folders` is false).
    pub enabled_folders: String,
    pub max_parental_rating: Option<i32>,
    pub created_at: String,
    pub last_login_date: Option<String>,
    pub last_activity_date: Option<String>,
}

impl UserRow {
    /// Library ids this user may access; empty for malformed JSON.
    pub fn enabled_folder_ids(&self) -> Vec<String> {
        serde_json::from_str(&self.enabled_folders).unwrap_or_default()
    }
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct SessionRow {
    pub id: String,
    pub token: String,
    pub user_id: String,
    pub client: String,
    pub device_name: String,
    pub device_id: String,
    pub app_version: String,
    pub last_activity_date: String,
    pub now_playing_item_id: Option<String>,
    pub position_ticks: i64,
    pub is_paused: bool,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ApiKeyRow {
    pub access_token: String,
    pub app_name: String,
    pub date_created: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ActivityLogRow {
    pub id: i64,
    pub name: String,
    pub overview: Option<String>,
    pub short_overview: Option<String>,
    #[serde(rename = "Type")]
    pub log_type: String,
    pub item_id: Option<String>,
    pub user_id: Option<String>,
    #[serde(rename = "Date")]
    pub date_created: String,
    pub severity: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct LibraryRow {
    pub id: String,
    pub name: String,
    pub collection_type: String,
    pub paths_json: String,
    pub created_at: String,
}

impl LibraryRow {
    pub fn paths(&self) -> Vec<String> {
        serde_json::from_str(&self.paths_json).unwrap_or_default()
    }
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ItemRow {
    pub id: String,
    pub parent_id: Option<String>,
    pub library_id: String,
    pub item_type: String,
    pub name: String,
    pub sort_name: String,
    pub original_title: Option<String>,
    pub overview: Option<String>,
    pub path: Option<String>,
    pub container: Option<String>,
    pub production_year: Option<i32>,
    pub premiere_date: Option<String>,
    pub index_number: Option<i32>,
    pub parent_index_number: Option<i32>,
    pub series_id: Option<String>,
    pub series_name: Option<String>,
    pub season_id: Option<String>,
    pub album_id: Option<String>,
    pub album_name: Option<String>,
    pub artist_names_json: String,
    pub genres_json: String,
    pub studios_json: String,
    pub people_json: String,
    pub chapters_json: String,
    pub community_rating: Option<f64>,
    pub official_rating: Option<String>,
    pub runtime_ticks: Option<i64>,
    pub media_streams_json: String,
    pub size_bytes: Option<i64>,
    pub date_created: String,
    pub date_modified: String,
}

impl ItemRow {
    pub fn artist_names(&self) -> Vec<String> {
        serde_json::from_str(&self.artist_names_json).unwrap_or_default()
    }
    pub fn genres(&self) -> Vec<String> {
        serde_json::from_str(&self.genres_json).unwrap_or_default()
    }
    pub fn studios(&self) -> Vec<String> {
        serde_json::from_str(&self.studios_json).unwrap_or_default()
    }
    pub fn people(&self) -> Vec<String> {
        serde_json::from_str(&self.people_json).unwrap_or_default()
    }
    pub fn chapters(&self) -> Vec<ChapterInfo> {
        serde_json::from_str(&self.chapters_json).unwrap_or_default()
    }
    pub fn media_streams(&self) -> Vec<MediaStreamInfo> {
        serde_json::from_str(&self.media_streams_json).unwrap_or_default()
    }
}

/// Upstream Jellyfin's `MetadataField` names, which are what field locks store.
pub const METADATA_FIELD_NAMES: [&str; 9] = [
    "Cast",
    "Genres",
    "ProductionLocations",
    "Studios",
    "Tags",
    "Name",
    "Overview",
    "Runtime",
    "OfficialRating",
];

/// An item's locks. A locked item keeps its metadata (everything but runtime) and artwork on
/// rescans and refreshes; a locked field keeps its value. Explicit edits ignore both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemLocks {
    pub is_locked: bool,
    /// Upstream `MetadataField` names, see [`METADATA_FIELD_NAMES`].
    pub locked_fields: Vec<String>,
}

impl ItemLocks {
    /// True when the whole item is locked or `field` is (field names ignore ASCII case).
    pub fn is_field_locked(&self, field: &str) -> bool {
        self.is_locked || self.has_field_lock(field)
    }

    fn has_field_lock(&self, field: &str) -> bool {
        self.locked_fields.iter().any(|f| f.eq_ignore_ascii_case(field))
    }

    /// Puts the values of locked fields in `original` back into `target`. The item lock covers
    /// every metadata field except runtime, which only the `Runtime` field lock keeps.
    pub fn restore_locked(&self, target: &mut ItemRow, original: &ItemRow) {
        if self.is_field_locked("Name") {
            target.name = original.name.clone();
            target.sort_name = original.sort_name.clone();
        }
        if self.is_field_locked("Overview") {
            target.overview = original.overview.clone();
        }
        if self.is_field_locked("Genres") {
            target.genres_json = original.genres_json.clone();
        }
        if self.is_field_locked("Studios") {
            target.studios_json = original.studios_json.clone();
        }
        if self.is_field_locked("Cast") {
            target.people_json = original.people_json.clone();
        }
        if self.is_field_locked("OfficialRating") {
            target.official_rating = original.official_rating.clone();
        }
        if self.has_field_lock("Runtime") {
            target.runtime_ticks = original.runtime_ticks;
        }
        if self.is_locked {
            target.original_title = original.original_title.clone();
            target.production_year = original.production_year;
            target.premiere_date = original.premiere_date.clone();
            target.community_rating = original.community_rating;
        }
    }
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ItemImageRow {
    pub item_id: String,
    pub image_type: String,
    pub path: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct UserItemDataRow {
    pub user_id: String,
    pub item_id: String,
    pub played: bool,
    pub play_count: i64,
    pub is_favorite: bool,
    pub playback_position_ticks: i64,
    pub last_played_date: Option<String>,
}

impl UserItemDataRow {
    pub fn empty(user_id: String, item_id: String) -> Self {
        Self {
            user_id,
            item_id,
            played: false,
            play_count: 0,
            is_favorite: false,
            playback_position_ticks: 0,
            last_played_date: None,
        }
    }
}

/// What a restricted user may see. Unrated items (NULL rating) are always visible;
/// episodes and seasons without their own rating use their series' rating.
#[derive(Debug, Clone)]
pub struct ItemAccess {
    /// Libraries the user may see; `None` means every library.
    pub library_ids: Option<Vec<String>>,
    /// Highest parental rating value the user may see; `None` means no limit.
    pub max_parental_rating: Option<i32>,
}

impl ItemAccess {
    /// Restrictions for `u`, or `None` for admins and unrestricted users.
    pub fn for_user(u: &UserRow) -> Option<ItemAccess> {
        if u.is_admin {
            return None;
        }
        let library_ids = (!u.enable_all_folders).then(|| u.enabled_folder_ids());
        if library_ids.is_none() && u.max_parental_rating.is_none() {
            return None;
        }
        Some(ItemAccess {
            library_ids,
            max_parental_rating: u.max_parental_rating,
        })
    }

    /// Whether the library itself is visible (ratings only apply to items).
    pub fn allows_library(&self, library_id: &str) -> bool {
        self.library_ids
            .as_ref()
            .is_none_or(|ids| ids.iter().any(|id| id == library_id))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ItemQuery {
    pub library_id: Option<String>,
    pub parent_id: Option<String>,
    pub recursive: bool,
    pub include_item_types: Vec<String>,
    pub exclude_item_types: Vec<String>,
    pub search_term: Option<String>,
    pub is_favorite: Option<bool>,
    pub is_played: Option<bool>,
    pub user_id: Option<String>,
    pub series_id: Option<String>,
    pub season_id: Option<String>,
    pub album_id: Option<String>,
    pub genres: Vec<String>,
    pub years: Vec<i32>,
    pub sort_by: Option<String>,
    pub sort_order: Option<String>,
    pub start_index: Option<i64>,
    pub limit: Option<i64>,
    /// Per-user restrictions; `None` returns every matching item.
    pub access: Option<ItemAccess>,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PlaylistRow {
    pub id: String,
    pub name: String,
    pub owner_user_id: String,
    pub media_type: String,
    pub item_ids_json: String,
    pub created_at: String,
}

impl PlaylistRow {
    pub fn item_ids(&self) -> Vec<String> {
        serde_json::from_str(&self.item_ids_json).unwrap_or_default()
    }
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CollectionRow {
    pub id: String,
    pub name: String,
    pub item_ids_json: String,
    pub created_at: String,
}

impl CollectionRow {
    pub fn item_ids(&self) -> Vec<String> {
        serde_json::from_str(&self.item_ids_json).unwrap_or_default()
    }
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TunerHostRow {
    pub id: String,
    #[serde(rename = "Type")]
    pub tuner_type: String,
    pub url: String,
    pub friendly_name: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EpgProviderRow {
    pub id: String,
    #[serde(rename = "Type")]
    pub provider_type: String,
    pub path_or_url: String,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct LiveTvChannelRow {
    pub id: String,
    pub tuner_host_id: String,
    pub name: String,
    pub channel_number: Option<String>,
    pub stream_url: String,
    pub logo_url: Option<String>,
    pub group_title: Option<String>,
    pub tvg_id: Option<String>,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct LiveTvProgramRow {
    pub id: String,
    pub channel_id: String,
    pub name: String,
    pub overview: Option<String>,
    pub start_date: String,
    pub end_date: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct LiveTvTimerRow {
    pub id: String,
    pub channel_id: String,
    pub program_id: Option<String>,
    pub name: String,
    pub start_date: String,
    pub end_date: String,
    pub status: String,
    pub recording_path: Option<String>,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct LiveTvRecordingRow {
    pub id: String,
    pub channel_id: Option<String>,
    pub name: String,
    pub path: String,
    pub start_date: String,
    pub end_date: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PluginRow {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub status: String,
    pub entry_path: Option<String>,
    pub config_json: String,
    /// The `plugin.json` it was discovered with.
    pub manifest_json: String,
    /// `bundled` or `user`.
    pub source: String,
    pub dir_path: Option<String>,
    /// Why the plugin is not running, for the dashboard.
    pub last_error: Option<String>,
}
