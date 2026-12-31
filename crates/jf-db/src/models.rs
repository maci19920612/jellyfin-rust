use std::collections::BTreeMap;
use jf_model::{ChapterInfo, MediaStreamInfo};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, Default, FromRow, Serialize, Deserialize)]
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
    /// Show missing-episode placeholders within seasons.
    pub display_missing_episodes: bool,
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
    /// The tracks in use, as media stream indexes; a subtitle of -1 is off, null is not known.
    pub audio_stream_index: Option<i64>,
    pub subtitle_stream_index: Option<i64>,
    pub media_source_id: Option<String>,
    pub play_method: Option<String>,
    /// When the session last sent a playback report.
    pub last_playback_check_in: Option<String>,
    /// The session's playback, also after it stopped: its item and when it started.
    pub playback_item_id: Option<String>,
    pub playback_started_at: Option<String>,
    /// When the session was asked to stop; null once it stopped or started another playback.
    pub stop_requested_at: Option<String>,
    /// Who took the playback over, if it was asked to stop for that: `Playstate`'s `TakenOverBy`
    /// as JSON.
    pub stop_taken_over_by: Option<String>,
    /// Whether the session ever opened a WebSocket, on which it gets playback commands.
    pub uses_socket: bool,
}

/// What a playback report says of its session, see [`crate::Db::update_session_playback`].
#[derive(Debug, Clone, Default)]
pub struct SessionPlayback {
    /// Null when nothing plays.
    pub item_id: Option<String>,
    pub position_ticks: i64,
    pub is_paused: bool,
    pub audio_stream_index: Option<i64>,
    pub subtitle_stream_index: Option<i64>,
    pub media_source_id: Option<String>,
    pub play_method: Option<String>,
    /// See the same fields of [`SessionRow`].
    pub playback_item_id: Option<String>,
    pub playback_started_at: Option<String>,
    pub stop_requested_at: Option<String>,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct ApiKeyRow {
    /// Numeric like upstream's `AuthenticationInfo.Id` (int64).
    pub id: i64,
    /// Display value: the key's first 4 characters + `…`. Only rows written before keys were
    /// hashed hold the full key here, until `jf_auth::ensure_api_keys_hashed` runs at startup.
    pub access_token: String,
    pub app_name: String,
    pub date_created: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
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
    /// Library options as JSON (provider order and disabled providers).
    pub options_json: String,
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
    /// `{"Tvdb": "81189", "Imdb": "tt…"}`.
    pub provider_ids_json: String,
    pub tags_json: String,
    pub production_locations_json: String,
    /// Series: `Continuing` or `Ended`.
    pub status: Option<String>,
    pub air_days_json: String,
    pub air_time: Option<String>,
    pub end_date: Option<String>,
    /// Series: the episode order (a plugin's display order id); `None` for the provider default.
    pub display_order: Option<String>,
    /// A missing season or episode known from a provider, without a file.
    pub is_virtual: bool,
    pub airs_before_season_number: Option<i32>,
    pub airs_before_episode_number: Option<i32>,
    pub airs_after_season_number: Option<i32>,
    pub tagline: Option<String>,
}

impl Default for ItemRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            parent_id: None,
            library_id: String::new(),
            item_type: String::new(),
            name: String::new(),
            sort_name: String::new(),
            original_title: None,
            overview: None,
            path: None,
            container: None,
            production_year: None,
            premiere_date: None,
            index_number: None,
            parent_index_number: None,
            series_id: None,
            series_name: None,
            season_id: None,
            album_id: None,
            album_name: None,
            artist_names_json: "[]".into(),
            genres_json: "[]".into(),
            studios_json: "[]".into(),
            people_json: "[]".into(),
            chapters_json: "[]".into(),
            community_rating: None,
            official_rating: None,
            runtime_ticks: None,
            media_streams_json: "[]".into(),
            size_bytes: None,
            date_created: String::new(),
            date_modified: String::new(),
            provider_ids_json: "{}".into(),
            tags_json: "[]".into(),
            production_locations_json: "[]".into(),
            status: None,
            air_days_json: "[]".into(),
            air_time: None,
            end_date: None,
            display_order: None,
            is_virtual: false,
            airs_before_season_number: None,
            airs_before_episode_number: None,
            airs_after_season_number: None,
            tagline: None,
        }
    }
}

impl ItemRow {
    pub fn provider_ids(&self) -> BTreeMap<String, String> {
        serde_json::from_str(&self.provider_ids_json).unwrap_or_default()
    }
    pub fn set_provider_ids(&mut self, ids: &BTreeMap<String, String>) {
        self.provider_ids_json = serde_json::to_string(ids).unwrap_or_else(|_| "{}".into());
    }
    pub fn tags(&self) -> Vec<String> {
        serde_json::from_str(&self.tags_json).unwrap_or_default()
    }
    pub fn air_days(&self) -> Vec<String> {
        serde_json::from_str(&self.air_days_json).unwrap_or_default()
    }
    pub fn production_locations(&self) -> Vec<String> {
        serde_json::from_str(&self.production_locations_json).unwrap_or_default()
    }

    /// Keeps what metadata providers added to `existing` (provider ids, tags, series and episode
    /// details) when the scanner rebuilds the row from the file. Ids this row already has (from
    /// the file name) replace existing ones with the same key.
    pub fn keep_provider_fields(&mut self, existing: &ItemRow) {
        let mut ids = existing.provider_ids();
        ids.extend(self.provider_ids());
        self.set_provider_ids(&ids);
        self.tags_json = existing.tags_json.clone();
        self.production_locations_json = existing.production_locations_json.clone();
        self.status = existing.status.clone();
        self.air_days_json = existing.air_days_json.clone();
        self.air_time = existing.air_time.clone();
        self.end_date = existing.end_date.clone();
        self.display_order = existing.display_order.clone();
        self.airs_before_season_number = existing.airs_before_season_number;
        self.airs_before_episode_number = existing.airs_before_episode_number;
        self.airs_after_season_number = existing.airs_after_season_number;
        self.tagline = existing.tagline.clone();
    }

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
        if self.is_field_locked("Tags") {
            target.tags_json = original.tags_json.clone();
        }
        if self.is_field_locked("ProductionLocations") {
            target.production_locations_json = original.production_locations_json.clone();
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
            target.tagline = original.tagline.clone();
            target.status = original.status.clone();
            target.air_days_json = original.air_days_json.clone();
            target.air_time = original.air_time.clone();
            target.end_date = original.end_date.clone();
            target.airs_before_season_number = original.airs_before_season_number;
            target.airs_before_episode_number = original.airs_before_episode_number;
            target.airs_after_season_number = original.airs_after_season_number;
        }
    }
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ItemImageRow {
    pub item_id: String,
    pub image_type: String,
    pub path: String,
}

impl ItemImageRow {
    /// Whether this is a frame the server grabbed from the item's video (`thumbs/{id}.jpg` in
    /// its data folder) rather than artwork: local artwork and providers replace it.
    pub fn is_screen_grab(&self) -> bool {
        let path = std::path::Path::new(&self.path);
        path.parent().and_then(|p| p.file_name()).is_some_and(|d| d == "thumbs")
            && path.file_name().is_some_and(|f| *f == *format!("{}.jpg", crate::normalize_id(&self.item_id)))
    }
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

/// A person: an actor, director, writer, producer or guest star.
#[derive(Debug, Clone, Default, FromRow, Serialize, Deserialize, PartialEq)]
pub struct PersonRow {
    pub id: String,
    pub name: String,
    pub sort_name: String,
    pub overview: Option<String>,
    pub birth_date: Option<String>,
    pub death_date: Option<String>,
    /// JSON array (birthplace).
    pub production_locations_json: String,
    /// JSON object, as on items.
    pub provider_ids_json: String,
    pub primary_image_path: Option<String>,
    pub date_modified: String,
    /// When providers were last asked about the person.
    pub last_refreshed: Option<String>,
}

impl PersonRow {
    pub fn provider_ids(&self) -> std::collections::BTreeMap<String, String> {
        serde_json::from_str(&self.provider_ids_json).unwrap_or_default()
    }

    pub fn production_locations(&self) -> Vec<String> {
        serde_json::from_str(&self.production_locations_json).unwrap_or_default()
    }
}

/// A person's place in an item's cast list.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize, PartialEq)]
pub struct ItemPersonRow {
    pub item_id: String,
    pub person_id: String,
    /// `Actor`, `GuestStar`, `Director`, `Writer` or `Producer`.
    pub kind: String,
    pub role: Option<String>,
    pub sort_order: i64,
}

/// One entry of an item's cast list to store.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewItemPerson {
    pub name: String,
    pub kind: String,
    pub role: Option<String>,
    /// Ids the provider knows the person by; added to the person's ids it does not have yet.
    pub provider_ids: std::collections::BTreeMap<String, String>,
}

/// Which items a query returns by whether they are missing-episode placeholders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VirtualItems {
    /// Only items with a file (the default everywhere).
    #[default]
    Hide,
    /// Both.
    Show,
    /// Only placeholders.
    Only,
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
    pub virtual_items: VirtualItems,
    /// Only items any of these people appear in.
    pub person_ids: Vec<String>,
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
#[derive(utoipa::ToSchema)]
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
#[derive(utoipa::ToSchema)]
pub struct EpgProviderRow {
    pub id: String,
    #[serde(rename = "Type")]
    pub provider_type: String,
    pub path_or_url: String,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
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
#[derive(utoipa::ToSchema)]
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
#[derive(utoipa::ToSchema)]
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
#[derive(utoipa::ToSchema)]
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
