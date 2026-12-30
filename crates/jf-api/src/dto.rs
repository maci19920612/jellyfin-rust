use std::collections::{BTreeMap, HashMap};

use jf_db::{
    ChapterInfo, ItemImageRow, ItemRow, LibraryRow, MediaStreamInfo, SessionRow, UserItemDataRow,
    UserRow,
};
use jf_model::stable_tag_hash;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct PublicSystemInfo {
    pub local_address: String,
    pub server_name: String,
    pub version: String,
    pub product_name: String,
    pub operating_system: String,
    pub id: String,
    pub startup_wizard_completed: bool,
    pub setup_token_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct SystemInfo {
    pub local_address: String,
    pub server_name: String,
    pub version: String,
    pub product_name: String,
    pub operating_system: String,
    pub id: String,
    pub startup_wizard_completed: bool,
    pub supports_library_monitor: bool,
    pub can_self_restart: bool,
    pub can_launch_web_browser: bool,
    pub has_pending_restart: bool,
    pub is_shutting_down: bool,
    pub has_update_available: bool,
    /// Short git commit hash the server was built from, or `"unknown"`.
    pub build_commit: String,
    /// Whether the server was built from a working tree with uncommitted changes.
    pub build_dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct BrandingOptions {
    pub login_disclaimer: String,
    pub custom_css: String,
    pub splashscreen_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct UserPolicyDto {
    pub is_administrator: bool,
    pub is_hidden: bool,
    pub is_disabled: bool,
    pub enable_all_folders: bool,
    pub enabled_folders: Vec<String>,
    pub max_parental_rating: Option<i32>,
    pub enable_media_playback: bool,
    pub enable_audio_playback_transcoding: bool,
    pub enable_video_playback_transcoding: bool,
    pub enable_playback_remuxing: bool,
    pub enable_remote_access: bool,
    pub authentication_provider_id: String,
    pub password_reset_provider_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct UserConfigurationDto {
    pub play_default_audio_track: bool,
    pub display_missing_episodes: bool,
    pub subtitle_mode: String,
    pub enable_local_password: bool,
    pub ordered_views: Vec<String>,
    pub latest_items_excludes: Vec<String>,
    pub my_media_excludes: Vec<String>,
    pub hide_played_in_latest: bool,
    pub remember_audio_selections: bool,
    pub remember_subtitle_selections: bool,
    pub enable_next_episode_auto_play: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct UserDto {
    pub name: String,
    pub server_id: String,
    pub id: String,
    pub has_password: bool,
    pub has_configured_password: bool,
    pub has_configured_easy_password: bool,
    pub enable_auto_login: bool,
    pub last_login_date: Option<String>,
    pub last_activity_date: Option<String>,
    pub configuration: UserConfigurationDto,
    pub policy: UserPolicyDto,
}

impl UserDto {
    pub fn from_row(row: &UserRow, server_id: &str) -> Self {
        let has_pw = !row.password_hash.is_empty();
        Self {
            name: row.name.clone(),
            server_id: server_id.to_string(),
            id: row.id.clone(),
            has_password: has_pw,
            has_configured_password: has_pw,
            has_configured_easy_password: false,
            enable_auto_login: false,
            last_login_date: row.last_login_date.clone(),
            last_activity_date: row.last_activity_date.clone(),
            configuration: UserConfigurationDto {
                play_default_audio_track: true,
                display_missing_episodes: row.display_missing_episodes,
                subtitle_mode: "Default".to_string(),
                enable_local_password: false,
                ordered_views: vec![],
                latest_items_excludes: vec![],
                my_media_excludes: vec![],
                hide_played_in_latest: true,
                remember_audio_selections: true,
                remember_subtitle_selections: true,
                enable_next_episode_auto_play: true,
            },
            policy: UserPolicyDto {
                is_administrator: row.is_admin,
                is_hidden: row.is_hidden,
                is_disabled: row.is_disabled,
                enable_all_folders: row.enable_all_folders,
                enabled_folders: row.enabled_folder_ids(),
                max_parental_rating: row.max_parental_rating,
                enable_media_playback: true,
                enable_audio_playback_transcoding: true,
                enable_video_playback_transcoding: true,
                enable_playback_remuxing: true,
                enable_remote_access: true,
                authentication_provider_id:
                    "Jellyfin.Server.Implementations.Users.DefaultAuthenticationProvider"
                        .to_string(),
                password_reset_provider_id:
                    "Jellyfin.Server.Implementations.Users.DefaultPasswordResetProvider"
                        .to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct SessionInfoDto {
    pub id: String,
    pub user_id: String,
    pub user_name: String,
    pub client: String,
    pub last_activity_date: String,
    pub device_name: String,
    pub device_id: String,
    pub application_version: String,
    pub is_active: bool,
    pub supports_media_control: bool,
    pub supports_remote_control: bool,
    pub server_id: String,
    /// Always empty: what a client says it can do isn't kept.
    pub playable_media_types: Vec<String>,
    /// Always empty, as `PlayableMediaTypes`.
    pub supported_commands: Vec<String>,
    pub has_custom_device_name: bool,
    pub play_state: PlayerStateInfoDto,
    /// What the session plays, if it is a library item that the caller may see. Absent also when
    /// the session is taken to be gone: its last report is too old, it doesn't answer a stop, or its
    /// WebSocket closed and it didn't come back.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub now_playing_item: Option<Box<BaseItemDto>>,
    /// When the session last sent a playback report; the year 1 if it never did, as upstream.
    pub last_playback_check_in: String,
}

/// How a session plays its item, from its last playback report.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct PlayerStateInfoDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_ticks: Option<i64>,
    pub can_seek: bool,
    pub is_paused: bool,
    /// Always false: reports of it aren't kept.
    pub is_muted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_stream_index: Option<i64>,
    /// -1 when subtitles are off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_stream_index: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_method: Option<String>,
    pub repeat_mode: String,
    pub playback_order: String,
}

impl PlayerStateInfoDto {
    fn idle() -> Self {
        Self {
            repeat_mode: "RepeatNone".to_string(),
            playback_order: "Default".to_string(),
            ..Self::default()
        }
    }
}

impl SessionInfoDto {
    pub fn from_rows(session: &SessionRow, user: &UserRow, server_id: &str) -> Self {
        Self {
            id: session.id.clone(),
            user_id: user.id.clone(),
            user_name: user.name.clone(),
            client: session.client.clone(),
            last_activity_date: session.last_activity_date.clone(),
            device_name: session.device_name.clone(),
            device_id: session.device_id.clone(),
            application_version: session.app_version.clone(),
            is_active: true,
            supports_media_control: false,
            supports_remote_control: false,
            server_id: server_id.to_string(),
            playable_media_types: Vec::new(),
            supported_commands: Vec::new(),
            has_custom_device_name: false,
            play_state: PlayerStateInfoDto::idle(),
            now_playing_item: None,
            last_playback_check_in: session
                .last_playback_check_in
                .clone()
                .unwrap_or_else(|| "0001-01-01T00:00:00.0000000Z".to_string()),
        }
    }

    /// Adds what the session plays: `item`, as its last playback report says.
    pub fn with_now_playing(mut self, session: &SessionRow, item: BaseItemDto) -> Self {
        self.play_state = PlayerStateInfoDto {
            position_ticks: Some(session.position_ticks),
            can_seek: true,
            is_paused: session.is_paused,
            audio_stream_index: session.audio_stream_index,
            subtitle_stream_index: session.subtitle_stream_index,
            media_source_id: session.media_source_id.clone(),
            play_method: session.play_method.clone(),
            ..PlayerStateInfoDto::idle()
        };
        self.now_playing_item = Some(Box::new(item));
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct AuthenticationResultDto {
    pub user: UserDto,
    pub session_info: SessionInfoDto,
    pub access_token: String,
    pub server_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct VirtualFolderInfoDto {
    pub name: String,
    pub locations: Vec<String>,
    pub collection_type: Option<String>,
    pub item_id: String,
    pub refresh_status: String,
    /// The provider order and disabled providers, in effective order, and the segment options.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_options: Option<LibraryOptionsDto>,
}

/// A library's options as `/Library/VirtualFolders` shows them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[derive(utoipa::ToSchema)]
pub struct LibraryOptionsDto {
    #[serde(flatten)]
    pub providers: crate::providers::ProviderOptions,
    #[serde(flatten)]
    pub segments: crate::segments::SegmentOptions,
}

impl VirtualFolderInfoDto {
    pub fn from_row(lib: &LibraryRow) -> Self {
        Self {
            name: lib.name.clone(),
            locations: lib.paths(),
            collection_type: Some(lib.collection_type.clone()),
            item_id: lib.id.clone(),
            refresh_status: "Idle".to_string(),
            library_options: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct UserItemDataDto {
    pub playback_position_ticks: i64,
    pub play_count: i64,
    pub is_favorite: bool,
    pub played: bool,
    pub key: String,
    pub last_played_date: Option<String>,
}

impl UserItemDataDto {
    pub fn from_row(row: &UserItemDataRow) -> Self {
        Self {
            playback_position_ticks: row.playback_position_ticks,
            play_count: row.play_count,
            is_favorite: row.is_favorite,
            played: row.played,
            key: row.item_id.clone(),
            last_played_date: row.last_played_date.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct MediaSourceInfoDto {
    pub protocol: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(rename = "Type")]
    pub source_type: String,
    pub container: Option<String>,
    pub size: Option<i64>,
    pub name: String,
    pub run_time_ticks: Option<i64>,
    pub supports_transcoding: bool,
    pub supports_direct_stream: bool,
    pub supports_direct_play: bool,
    pub is_remote: bool,
    pub media_streams: Vec<MediaStreamInfo>,
    pub direct_stream_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcoding_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcoding_sub_protocol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcoding_container: Option<String>,
    /// Whether `/MediaSegments/{itemId}` has segments for the item (set by the handlers).
    #[serde(default)]
    pub has_segments: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct PersonDto {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(rename = "Type", default = "default_actor_type")]
    pub person_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    /// The person's item id (`/Items/{Id}`, `/Persons/{Name}`), when the cast is linked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_image_tag: Option<String>,
}

/// The image tag of a person's stored photo.
pub fn person_image_tag(person: &jf_db::PersonRow) -> Option<String> {
    person
        .primary_image_path
        .as_deref()
        .map(|path| jf_model::stable_tag_hash(&format!("{path}:{}", person.date_modified)))
}

/// Adds person ids to a cast list built from `people_json`: entry `n` gets the person linked at
/// position `n` when the names match.
pub fn link_people(people: &mut [PersonDto], links: &[(jf_db::ItemPersonRow, jf_db::PersonRow)]) {
    for (link, person) in links {
        if let Some(dto) = usize::try_from(link.sort_order).ok().and_then(|n| people.get_mut(n))
            && dto.name.trim().eq_ignore_ascii_case(person.name.trim())
        {
            dto.id = Some(person.id.clone());
            dto.primary_image_tag = person_image_tag(person);
        }
    }
}

fn default_actor_type() -> String {
    "Actor".to_string()
}

fn parse_people_json(raw: &str) -> Vec<PersonDto> {
    if let Ok(structured) = serde_json::from_str::<Vec<PersonDto>>(raw) {
        return structured;
    }
    serde_json::from_str::<Vec<String>>(raw)
        .unwrap_or_default()
        .into_iter()
        .map(|name| PersonDto {
            name,
            role: None,
            person_type: "Actor".to_string(),
            image_url: None,
            id: None,
            primary_image_tag: None,
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct BaseItemDto {
    pub name: String,
    pub server_id: String,
    pub id: String,
    pub sort_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub production_year: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub premiere_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_index_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artists: Vec<String>,
    pub genres: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub studios: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<PersonDto>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chapters: Vec<ChapterInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub community_rating: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub official_rating: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_time_ticks: Option<i64>,
    pub is_folder: bool,
    /// Whether this user may delete the item (and its files) with `DELETE /Items/{id}`.
    pub can_delete: bool,
    #[serde(rename = "Type")]
    pub item_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    pub image_tags: HashMap<String, String>,
    pub backdrop_image_tags: Vec<String>,
    pub date_created: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_data: Option<UserItemDataDto>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub media_sources: Vec<MediaSourceInfoDto>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub media_streams: Vec<MediaStreamInfo>,
    /// Whether the item is locked against rescans and refreshes (single-item responses only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_data: Option<bool>,
    /// Upstream `MetadataField` names of locked fields (single-item responses only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked_fields: Option<Vec<String>>,
    /// Always present (`{}` without ids): Jellyfin clients expect the object.
    #[serde(default)]
    pub provider_ids: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub production_locations: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub air_days: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub air_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_order: Option<String>,
    /// `FileSystem`, or `Virtual` for a missing season or episode.
    #[serde(default)]
    pub location_type: String,
    /// `true` for a missing (virtual) episode; omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_missing: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airs_before_season_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airs_before_episode_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airs_after_season_number: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taglines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_urls: Vec<ExternalUrlDto>,
    /// A video's trickplay sheets, `{mediaSourceId: {width: info}}`, when asked for (see
    /// `crate::trickplay::add_to_dtos`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trickplay: Option<BTreeMap<String, BTreeMap<String, TrickplayInfoDto>>>,
}

/// One width of a video's trickplay sheets (upstream `TrickplayInfoDto`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct TrickplayInfoDto {
    pub width: i64,
    pub height: i64,
    pub tile_width: i64,
    pub tile_height: i64,
    pub thumbnail_count: i64,
    /// Milliseconds between two frames.
    pub interval: i64,
    /// Peak bits per second.
    pub bandwidth: i64,
}

impl From<&jf_db::TrickplayInfoRow> for TrickplayInfoDto {
    fn from(row: &jf_db::TrickplayInfoRow) -> Self {
        Self {
            width: row.width,
            height: row.height,
            tile_width: row.tile_width,
            tile_height: row.tile_height,
            thumbnail_count: row.thumbnail_count,
            interval: row.interval_ms,
            bandwidth: row.bandwidth,
        }
    }
}

/// A link to the item on another site, such as its TheTVDB page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct ExternalUrlDto {
    pub name: String,
    pub url: String,
}

impl BaseItemDto {
    pub fn from_item(
        row: &ItemRow,
        server_id: &str,
        images: Option<&[ItemImageRow]>,
        user_data: Option<&UserItemDataRow>,
        include_paths: bool,
    ) -> Self {
        let is_folder = matches!(
            row.item_type.as_str(),
            "Series" | "Season" | "MusicArtist" | "MusicAlbum" | "Folder" | "CollectionFolder"
        );
        let media_type = match row.item_type.as_str() {
            "Movie" | "Episode" | "Video" => Some("Video".to_string()),
            "Audio" => Some("Audio".to_string()),
            _ => None,
        };

        let mut image_tags = HashMap::new();
        let mut backdrop_image_tags = Vec::new();
        if let Some(imgs) = images {
            for img in imgs {
                let tag = image_file_tag(&img.path);
                if img.image_type.eq_ignore_ascii_case("Backdrop") {
                    backdrop_image_tags.push(tag);
                } else {
                    image_tags.insert(img.image_type.clone(), tag);
                }
            }
        }

        let parsed_streams = row.media_streams();
        let media_sources = if !is_folder && row.path.is_some() {
            vec![build_media_source_with_streams(
                row,
                parsed_streams.clone(),
                include_paths,
            )]
        } else {
            vec![]
        };

        Self {
            name: row.name.clone(),
            server_id: server_id.to_string(),
            id: row.id.clone(),
            sort_name: row.sort_name.clone(),
            original_title: row.original_title.clone(),
            overview: row.overview.clone(),
            path: include_paths.then(|| row.path.clone()).flatten(),
            container: row.container.clone(),
            production_year: row.production_year,
            premiere_date: row.premiere_date.clone(),
            index_number: row.index_number,
            parent_index_number: row.parent_index_number,
            parent_id: row.parent_id.clone().or_else(|| Some(row.library_id.clone())),
            series_id: row.series_id.clone(),
            series_name: row.series_name.clone(),
            season_id: row.season_id.clone(),
            album_id: row.album_id.clone(),
            album: row.album_name.clone(),
            artists: row.artist_names(),
            genres: row.genres(),
            studios: row.studios(),
            people: parse_people_json(&row.people_json),
            chapters: row.chapters(),
            community_rating: row.community_rating,
            official_rating: row.official_rating.clone(),
            run_time_ticks: row.runtime_ticks,
            is_folder,
            // Callers pass the admin flag as `include_paths`; only admins may delete.
            can_delete: include_paths
                && matches!(
                    row.item_type.as_str(),
                    "Movie" | "Episode" | "Audio" | "Series" | "Season" | "MusicAlbum" | "MusicArtist"
                ),
            item_type: row.item_type.clone(),
            collection_type: None,
            media_type,
            image_tags,
            backdrop_image_tags,
            date_created: row.date_created.clone(),
            user_data: user_data.map(UserItemDataDto::from_row),
            media_sources,
            media_streams: parsed_streams,
            lock_data: None,
            locked_fields: None,
            provider_ids: row.provider_ids(),
            tags: row.tags(),
            production_locations: row.production_locations(),
            status: row.status.clone(),
            air_days: row.air_days(),
            air_time: row.air_time.clone(),
            end_date: row.end_date.clone(),
            display_order: row.display_order.clone(),
            location_type: if row.is_virtual { "Virtual" } else { "FileSystem" }.to_string(),
            is_missing: (row.is_virtual && row.item_type == "Episode").then_some(true),
            airs_before_season_number: row.airs_before_season_number,
            airs_before_episode_number: row.airs_before_episode_number,
            airs_after_season_number: row.airs_after_season_number,
            taglines: row.tagline.iter().cloned().collect(),
            external_urls: Vec::new(),
            trickplay: None,
        }
    }

    /// Adds the item's locks, as single-item responses carry them.
    pub fn with_locks(mut self, locks: &jf_db::ItemLocks) -> Self {
        self.lock_data = Some(locks.is_locked);
        self.locked_fields = Some(locks.locked_fields.clone());
        self
    }

    pub fn from_library_view(lib: &LibraryRow, server_id: &str, include_paths: bool) -> Self {
        Self {
            name: lib.name.clone(),
            server_id: server_id.to_string(),
            id: lib.id.clone(),
            sort_name: lib.name.to_ascii_lowercase(),
            original_title: None,
            overview: None,
            path: include_paths.then(|| lib.paths().into_iter().next()).flatten(),
            container: None,
            production_year: None,
            premiere_date: None,
            index_number: None,
            parent_index_number: None,
            parent_id: None,
            series_id: None,
            series_name: None,
            season_id: None,
            album_id: None,
            album: None,
            artists: vec![],
            genres: vec![],
            studios: vec![],
            people: vec![],
            chapters: vec![],
            community_rating: None,
            official_rating: None,
            run_time_ticks: None,
            is_folder: true,
            can_delete: false,
            item_type: "CollectionFolder".to_string(),
            collection_type: Some(lib.collection_type.clone()),
            media_type: None,
            image_tags: HashMap::new(),
            backdrop_image_tags: vec![],
            date_created: lib.created_at.clone(),
            user_data: None,
            media_sources: vec![],
            media_streams: vec![],
            lock_data: None,
            locked_fields: None,
            provider_ids: BTreeMap::new(),
            tags: vec![],
            production_locations: vec![],
            status: None,
            air_days: vec![],
            air_time: None,
            end_date: None,
            display_order: None,
            location_type: "FileSystem".to_string(),
            is_missing: None,
            airs_before_season_number: None,
            airs_before_episode_number: None,
            airs_after_season_number: None,
            taglines: vec![],
            external_urls: vec![],
            trickplay: None,
        }
    }
}

pub fn build_media_source(row: &ItemRow, include_paths: bool) -> MediaSourceInfoDto {
    build_media_source_with_streams(row, row.media_streams(), include_paths)
}

fn build_media_source_with_streams(
    row: &ItemRow,
    mut media_streams: Vec<MediaStreamInfo>,
    include_paths: bool,
) -> MediaSourceInfoDto {
    let is_audio = row.item_type == "Audio";
    let stream_url = if is_audio {
        format!("/Audio/{}/stream?static=true", row.id)
    } else {
        format!("/Videos/{}/stream?static=true", row.id)
    };

    if let Some(ref path_str) = row.path {
        let base_idx = media_streams
            .iter()
            .map(|s| s.index)
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        // Only lists the sidecars' names; `get_subtitle` resolves the one it opens.
        for (offset, ext_sub) in
            jf_media::discover_external_subtitles(std::path::Path::new(path_str))
                .into_iter()
                .enumerate()
        {
            let lang = ext_sub.language.clone();
            let display_title = ext_sub.title.clone().or_else(|| match &lang {
                Some(l) => Some(format!("{} ({})", l.to_ascii_uppercase(), ext_sub.codec)),
                None => Some(format!("External ({})", ext_sub.codec)),
            });
            media_streams.push(MediaStreamInfo {
                codec: Some(ext_sub.codec),
                stream_type: "Subtitle".to_string(),
                index: base_idx + offset as i32,
                language: lang,
                title: display_title.clone(),
                display_title,
                width: None,
                height: None,
                bit_rate: None,
                channels: None,
                sample_rate: None,
                is_default: ext_sub.is_default,
                is_forced: ext_sub.is_forced,
                is_external: true,
            });
        }
    }

    MediaSourceInfoDto {
        protocol: "File".to_string(),
        id: row.id.clone(),
        path: include_paths.then(|| row.path.clone()).flatten(),
        source_type: "Default".to_string(),
        container: row.container.clone(),
        size: row.size_bytes,
        name: row.name.clone(),
        run_time_ticks: row.runtime_ticks,
        supports_transcoding: !is_audio,
        supports_direct_stream: true,
        supports_direct_play: true,
        is_remote: false,
        media_streams,
        direct_stream_url: stream_url,
        transcoding_url: (!is_audio)
            .then(|| format!("/Videos/{}/master.m3u8?MediaSourceId={}", row.id, row.id)),
        transcoding_sub_protocol: (!is_audio).then(|| "hls".to_string()),
        transcoding_container: (!is_audio).then(|| "ts".to_string()),
        has_segments: false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct QueryResult<T> {
    pub items: Vec<T>,
    pub total_record_count: i64,
    pub start_index: i64,
}

/// A stream token and its lifetime, from `POST /Items/{id}/StreamToken` or
/// `POST /Auth/ImageToken`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct StreamTokenDto {
    pub stream_token: String,
    pub expires_in_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct PlaybackInfoResponseDto {
    pub media_sources: Vec<MediaSourceInfoDto>,
    pub play_session_id: String,
}

/// Computes an image tag from the file's path, byte length, and mtime so replacing
/// an image at the same path produces a new tag immediately.
fn image_file_tag(path: &str) -> String {
    if let Ok(meta) = std::fs::metadata(path) {
        let len = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        return stable_tag_hash(&format!("{path}:{len}:{mtime}"));
    }
    stable_tag_hash(path)
}

impl BaseItemDto {
    /// A person as an item: biography, birth date (`PremiereDate`), death date (`EndDate`),
    /// birthplace (`ProductionLocations`), ids and photo.
    pub fn from_person(person: &jf_db::PersonRow, server_id: &str) -> Self {
        let row = ItemRow {
            id: person.id.clone(),
            library_id: String::new(),
            item_type: "Person".to_string(),
            name: person.name.clone(),
            sort_name: person.sort_name.clone(),
            overview: person.overview.clone(),
            premiere_date: person.birth_date.clone(),
            production_year: person.birth_date.as_deref().and_then(|d| d.get(..4)).and_then(|y| y.parse().ok()),
            end_date: person.death_date.clone(),
            production_locations_json: person.production_locations_json.clone(),
            provider_ids_json: person.provider_ids_json.clone(),
            date_created: person.date_modified.clone(),
            date_modified: person.date_modified.clone(),
            ..Default::default()
        };
        let mut dto = BaseItemDto::from_item(&row, server_id, None, None, false);
        dto.is_folder = false;
        if let Some(tag) = person_image_tag(person) {
            dto.image_tags.insert("Primary".to_string(), tag);
        }
        dto
    }

    /// The person as an item row, for helpers that take items (external links).
    pub fn person_row(person: &jf_db::PersonRow) -> ItemRow {
        ItemRow {
            id: person.id.clone(),
            item_type: "Person".to_string(),
            name: person.name.clone(),
            provider_ids_json: person.provider_ids_json.clone(),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(item_type: &str) -> ItemRow {
        ItemRow {
            id: "i1".into(),
            library_id: "l1".into(),
            item_type: item_type.into(),
            name: "Example".into(),
            sort_name: "example".into(),
            ..Default::default()
        }
    }

    #[test]
    fn dto_exposes_provider_ids_and_location_type() {
        let mut series = row("Series");
        series.set_provider_ids(&[("Tvdb".to_string(), "81189".to_string())].into());
        series.status = Some("Continuing".into());
        series.air_days_json = r#"["Sunday"]"#.into();
        series.tagline = Some("A line".into());
        series.display_order = Some("dvd".into());
        let v = serde_json::to_value(BaseItemDto::from_item(&series, "s", None, None, false)).unwrap();
        assert_eq!(v["ProviderIds"]["Tvdb"], "81189");
        assert_eq!(v["LocationType"], "FileSystem");
        assert!(v.get("IsMissing").is_none());
        assert_eq!(v["Status"], "Continuing");
        assert_eq!(v["AirDays"][0], "Sunday");
        assert_eq!(v["Taglines"][0], "A line");
        assert_eq!(v["DisplayOrder"], "dvd");
        assert!(v.get("ExternalUrls").is_none(), "empty links are skipped");

        // Jellyfin clients expect the object even without ids.
        let v = serde_json::to_value(BaseItemDto::from_item(&row("Movie"), "s", None, None, false)).unwrap();
        assert_eq!(v["ProviderIds"], serde_json::json!({}));
        assert!(v.get("Taglines").is_none());

        let mut missing = row("Episode");
        missing.is_virtual = true;
        missing.airs_before_season_number = Some(2);
        let v = serde_json::to_value(BaseItemDto::from_item(&missing, "s", None, None, false)).unwrap();
        assert_eq!(v["LocationType"], "Virtual");
        assert_eq!(v["IsMissing"], true);
        assert_eq!(v["AirsBeforeSeasonNumber"], 2);
        assert!(v.get("MediaSources").is_none(), "a virtual episode has nothing to play");
    }
}
