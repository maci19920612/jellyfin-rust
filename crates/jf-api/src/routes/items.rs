use std::path::Path as FsPath;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::StatusCode;
use jf_db::{ItemAccess, ItemQuery, ItemRow, MediaSegmentDto, UserRow};
use jf_metadata::parse_lrc_str;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::dto::{BaseItemDto, QueryResult};
use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Items", get(query_items))
        .route("/Users/{user_id}/Items", get(query_items_for_user))
        .route("/Items/Latest", get(latest_items))
        .route("/Users/{user_id}/Items/Latest", get(latest_items_for_user))
        .route("/UserItems/Resume", get(resume_items))
        .route("/Users/{user_id}/Items/Resume", get(resume_items_for_user))
        .route("/Items/Counts", get(item_counts))
        .route("/Items/Filters", get(item_filters))
        .route("/Items/Filters2", get(item_filters))
        .route("/Search/Hints", get(search_hints))
        .route("/Genres", get(list_genres))
        .route("/MusicGenres", get(list_genres))
        .route("/Studios", get(list_studios))
        .route("/Years", get(list_years))
        .route("/Artists", get(list_artists))
        .route("/Artists/AlbumArtists", get(list_artists))
        .route(
            "/MediaSegments/{item_id}",
            get(media_segments).post(set_media_segments),
        )
        .route("/Audio/{item_id}/Lyrics", get(item_lyrics))
        .route("/Playlists", post(create_playlist))
        .route("/Playlists/{playlist_id}/Items", get(get_playlist_items).post(add_playlist_items))
        .route("/Collections", post(create_collection))
        .route("/Collections/{collection_id}/Items", post(add_collection_items))
        .route(
            "/Items/{item_id}",
            get(get_item)
                .post(crate::routes::metadata::update_item_metadata)
                .delete(delete_item),
        )
        .route("/Items/{item_id}/Similar", get(similar_items))
        .route("/Users/{user_id}/Items/{item_id}", get(get_item_for_user))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemsQueryParams {
    #[serde(alias = "ParentId")]
    pub parent_id: Option<String>,
    #[serde(default, alias = "Recursive")]
    pub recursive: bool,
    #[serde(alias = "IncludeItemTypes")]
    pub include_item_types: Option<String>,
    #[serde(alias = "ExcludeItemTypes")]
    pub exclude_item_types: Option<String>,
    #[serde(alias = "SearchTerm")]
    pub search_term: Option<String>,
    #[serde(alias = "SortBy")]
    pub sort_by: Option<String>,
    #[serde(alias = "SortOrder")]
    pub sort_order: Option<String>,
    #[serde(alias = "StartIndex")]
    pub start_index: Option<i64>,
    #[serde(alias = "Limit")]
    pub limit: Option<i64>,
    #[serde(alias = "IsFavorite")]
    pub is_favorite: Option<bool>,
    #[serde(alias = "IsPlayed")]
    pub is_played: Option<bool>,
    #[serde(alias = "Filters")]
    pub filters: Option<String>,
    #[serde(alias = "Genres")]
    pub genres: Option<String>,
    #[serde(alias = "Years")]
    pub years: Option<String>,
    /// `true`: only missing-episode placeholders; `false`: none.
    #[serde(alias = "IsMissing")]
    pub is_missing: Option<bool>,
    /// `FileSystem` and/or `Virtual`.
    #[serde(alias = "LocationTypes")]
    pub location_types: Option<String>,
    /// Only items these people (comma-separated ids) appear in.
    #[serde(alias = "PersonIds")]
    pub person_ids: Option<String>,
    /// Optional fields to add; only `Trickplay` changes anything.
    #[serde(alias = "Fields")]
    pub fields: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LatestQueryParams {
    #[serde(alias = "ParentId")]
    parent_id: Option<String>,
    #[serde(alias = "IncludeItemTypes")]
    include_item_types: Option<String>,
    #[serde(alias = "Limit")]
    limit: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchHintsQuery {
    #[serde(alias = "SearchTerm")]
    search_term: Option<String>,
    #[serde(alias = "Limit")]
    limit: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct ItemCountsDto {
    movie_count: i64,
    series_count: i64,
    episode_count: i64,
    artist_count: i64,
    album_count: i64,
    song_count: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CreatePlaylistBody {
    #[serde(alias = "name")]
    name: String,
    #[serde(default, alias = "ids")]
    ids: Vec<String>,
    #[serde(default = "default_video", alias = "mediaType")]
    media_type: String,
}

fn default_video() -> String {
    "Video".to_string()
}

#[derive(Debug, Default, Deserialize)]
struct IdsQuery {
    ids: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateCollectionQuery {
    name: String,
    ids: Option<String>,
}

/// Whether the comma-separated `Fields` list asks for `field` (ignoring case).
fn wants_field(fields: Option<&str>, field: &str) -> bool {
    fields.is_some_and(|f| f.split(',').any(|f| f.trim().eq_ignore_ascii_case(field)))
}

fn split_csv(val: Option<String>) -> Vec<String> {
    val.map(|s| {
        s.split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}

pub async fn hydrate_items(
    state: &AppState,
    user_id: &str,
    include_paths: bool,
    rows: &[ItemRow],
) -> Result<Vec<BaseItemDto>, ApiError> {
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let images_map = state.db.get_images_for_items(&ids).await?;
    let user_data_map = state.db.get_user_data_for_items(user_id, &ids).await?;

    let dtos = rows
        .iter()
        .map(|row| {
            let imgs = images_map.get(&row.id).map(|v| v.as_slice());
            let ud = user_data_map
                .get(&row.id)
                .cloned()
                .unwrap_or_else(|| jf_db::UserItemDataRow::empty(user_id.to_string(), row.id.clone()));
            BaseItemDto::from_item(row, &server_id, imgs, Some(&ud), include_paths)
        })
        .collect();
    Ok(dtos)
}

async fn run_item_query(
    state: &AppState,
    user: &UserRow,
    params: ItemsQueryParams,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let mut is_favorite = params.is_favorite;
    let mut is_played = params.is_played;
    for f in split_csv(params.filters) {
        match f.to_ascii_lowercase().as_str() {
            "isfavorite" => is_favorite = Some(true),
            "isplayed" => is_played = Some(true),
            "isunplayed" => is_played = Some(false),
            _ => {}
        }
    }
    let fields = params.fields.clone();
    let years: Vec<i32> = split_csv(params.years)
        .into_iter()
        .filter_map(|y| y.parse::<i32>().ok())
        .collect();

    let query = ItemQuery {
        parent_id: params.parent_id,
        recursive: params.recursive,
        include_item_types: split_csv(params.include_item_types),
        exclude_item_types: split_csv(params.exclude_item_types),
        search_term: params.search_term,
        is_favorite,
        is_played,
        user_id: Some(user.id.clone()),
        genres: split_csv(params.genres),
        years,
        sort_by: params.sort_by,
        sort_order: params.sort_order,
        start_index: params.start_index.map(|s| s.max(0)),
        limit: params.limit.map(|l| l.clamp(0, 1000)),
        access: ItemAccess::for_user(user),
        virtual_items: crate::missing::virtual_filter(params.is_missing, params.location_types.as_deref(), false),
        person_ids: split_csv(params.person_ids),
        ..Default::default()
    };

    let (rows, total) = state.db.query_items(&query).await?;
    let mut items = hydrate_items(state, &user.id, user.is_admin, &rows).await?;
    if wants_field(fields.as_deref(), "Trickplay") {
        crate::trickplay::add_to_dtos(state, &mut items).await?;
    }

    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: params.start_index.unwrap_or(0),
    }))
}

async fn query_items(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(params): Query<ItemsQueryParams>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    run_item_query(&state, &auth.user, params).await
}

async fn query_items_for_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(_user_id): Path<String>,
    Query(params): Query<ItemsQueryParams>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    run_item_query(&state, &auth.user, params).await
}

async fn similar_items(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(params): Query<ItemsQueryParams>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let norm = jf_db::normalize_id(&item_id);
    let access = ItemAccess::for_user(&auth.user);
    let Some(cur) = state.db.get_item_with_access(&norm, access.as_ref()).await? else {
        return Ok(Json(QueryResult {
            items: vec![],
            total_record_count: 0,
            start_index: 0,
        }));
    };
    let limit = params.limit.unwrap_or(12).clamp(1, 100);
    let (rows, _) = state
        .db
        .query_items(&ItemQuery {
            include_item_types: vec![cur.item_type],
            limit: Some(limit + 1),
            access,
            ..Default::default()
        })
        .await?;
    let filtered: Vec<ItemRow> = rows
        .into_iter()
        .filter(|r| r.id != norm)
        .take(limit as usize)
        .collect();
    let total = filtered.len() as i64;
    let items = hydrate_items(&state, &auth.user.id, auth.user.is_admin, &filtered).await?;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn resume_items(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(params): Query<ItemsQueryParams>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let limit = params.limit.unwrap_or(12).clamp(1, 100);
    let access = ItemAccess::for_user(&auth.user);
    let rows = state
        .db
        .list_resume_items(&auth.user.id, limit, access.as_ref())
        .await?;
    let total = rows.len() as i64;
    let items = hydrate_items(&state, &auth.user.id, auth.user.is_admin, &rows).await?;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn resume_items_for_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(_user_id): Path<String>,
    Query(params): Query<ItemsQueryParams>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let limit = params.limit.unwrap_or(12).clamp(1, 100);
    let access = ItemAccess::for_user(&auth.user);
    let rows = state
        .db
        .list_resume_items(&auth.user.id, limit, access.as_ref())
        .await?;
    let total = rows.len() as i64;
    let items = hydrate_items(&state, &auth.user.id, auth.user.is_admin, &rows).await?;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn fetch_single_item(
    state: &AppState,
    user: &UserRow,
    item_id: &str,
) -> Result<Json<BaseItemDto>, ApiError> {
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    if let Some(lib) = state.db.get_library_by_id(item_id).await?
        && ItemAccess::for_user(user).is_none_or(|a| a.allows_library(&lib.id))
    {
        return Ok(Json(BaseItemDto::from_library_view(&lib, &server_id, user.is_admin)));
    }
    let item = match state.get_accessible_item(user, item_id).await {
        Ok(item) => item,
        Err(ApiError::NotFound(msg)) => {
            // A person's id.
            let person = state.db.get_person(item_id).await?;
            return match crate::routes::persons::visible(state, user, person).await? {
                Some(person) => Ok(Json(crate::routes::persons::person_dto(state, &person).await?)),
                None => Err(ApiError::NotFound(msg)),
            };
        }
        Err(e) => return Err(e),
    };
    let imgs = state.db.get_item_images(&item.id).await?;
    let ud = state.db.get_user_item_data(&user.id, &item.id).await?;
    let locks = state.db.get_item_locks(&item.id).await?;
    let mut dto = BaseItemDto::from_item(&item, &server_id, Some(&imgs), Some(&ud), user.is_admin)
        .with_locks(&locks);
    crate::dto::link_people(&mut dto.people, &state.db.item_people(&item.id).await?);
    // Only single items carry links: lists would pay for them on every row.
    let series = match &item.series_id {
        Some(id) => state.db.get_item_by_id(id).await?,
        None => None,
    };
    let plugins = state.plugins.active().await;
    dto.external_urls = crate::external_urls::external_urls(&item, series.as_ref(), &plugins);
    // A single item has every field, as upstream gives it.
    crate::trickplay::add_to_dtos(state, std::slice::from_mut(&mut dto)).await?;
    Ok(Json(dto))
}

async fn get_item(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<BaseItemDto>, ApiError> {
    fetch_single_item(&state, &auth.user, &item_id).await
}

async fn get_item_for_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<BaseItemDto>, ApiError> {
    fetch_single_item(&state, &auth.user, &item_id).await
}

async fn delete_item(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    // Admin only: admins see every item.
    let item = state
        .db
        .get_item_by_id(&item_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Item {item_id} not found")))?;
    crate::media_delete::delete_item_media(&state, &item).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn latest_items(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(params): Query<LatestQueryParams>,
) -> Result<Json<Vec<BaseItemDto>>, ApiError> {
    let include = split_csv(params.include_item_types);
    let limit = params.limit.unwrap_or(20).clamp(1, 100);
    let access = ItemAccess::for_user(&auth.user);
    let rows = state
        .db
        .get_latest_items(params.parent_id.as_deref(), &include, limit, access.as_ref())
        .await?;
    let items = hydrate_items(&state, &auth.user.id, auth.user.is_admin, &rows).await?;
    Ok(Json(items))
}

async fn latest_items_for_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(_user_id): Path<String>,
    Query(params): Query<LatestQueryParams>,
) -> Result<Json<Vec<BaseItemDto>>, ApiError> {
    latest_items(auth, State(state), Query(params)).await
}

async fn item_counts(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ItemCountsDto>, ApiError> {
    let access = ItemAccess::for_user(&auth.user);
    let counts = state.db.count_items_by_type(access.as_ref()).await?;
    Ok(Json(ItemCountsDto {
        movie_count: *counts.get("Movie").unwrap_or(&0),
        series_count: *counts.get("Series").unwrap_or(&0),
        episode_count: *counts.get("Episode").unwrap_or(&0),
        artist_count: *counts.get("MusicArtist").unwrap_or(&0),
        album_count: *counts.get("MusicAlbum").unwrap_or(&0),
        song_count: *counts.get("Audio").unwrap_or(&0),
    }))
}

async fn item_filters(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let access = ItemAccess::for_user(&auth.user);
    let genres = state
        .db
        .list_distinct_json_field("genres_json", access.as_ref())
        .await?;
    let years = state.db.list_distinct_years(access.as_ref()).await?;
    Ok(Json(json!({
        "Genres": genres,
        "Years": years,
        "OfficialRatings": [],
        "Tags": []
    })))
}

async fn search_hints(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SearchHintsQuery>,
) -> Result<Json<Value>, ApiError> {
    let (rows, total) = state
        .db
        .query_items(&ItemQuery {
            search_term: q.search_term,
            limit: Some(q.limit.unwrap_or(20).clamp(1, 100)),
            access: ItemAccess::for_user(&auth.user),
            ..Default::default()
        })
        .await?;
    let hints: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "ItemId": r.id,
                "Id": r.id,
                "Name": r.name,
                "Type": r.item_type,
                "ProductionYear": r.production_year,
                "RunTimeTicks": r.runtime_ticks
            })
        })
        .collect();
    Ok(Json(json!({ "SearchHints": hints, "TotalRecordCount": total })))
}

async fn list_genres(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<Value>>, ApiError> {
    let access = ItemAccess::for_user(&auth.user);
    let vals = state
        .db
        .list_distinct_json_field("genres_json", access.as_ref())
        .await?;
    let total = vals.len() as i64;
    let items = vals
        .into_iter()
        .map(|g| json!({ "Name": g, "Type": "Genre" }))
        .collect();
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn list_studios(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<Value>>, ApiError> {
    let access = ItemAccess::for_user(&auth.user);
    let vals = state
        .db
        .list_distinct_json_field("studios_json", access.as_ref())
        .await?;
    let total = vals.len() as i64;
    let items = vals
        .into_iter()
        .map(|s| json!({ "Name": s, "Type": "Studio" }))
        .collect();
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn list_years(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<Value>>, ApiError> {
    let access = ItemAccess::for_user(&auth.user);
    let vals = state.db.list_distinct_years(access.as_ref()).await?;
    let total = vals.len() as i64;
    let items = vals
        .into_iter()
        .map(|y| json!({ "Name": y.to_string(), "Type": "Year" }))
        .collect();
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn list_artists(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let (rows, total) = state
        .db
        .query_items(&ItemQuery {
            include_item_types: vec!["MusicArtist".to_string()],
            access: ItemAccess::for_user(&auth.user),
            ..Default::default()
        })
        .await?;
    let items = hydrate_items(&state, &auth.user.id, auth.user.is_admin, &rows).await?;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

fn classify_chapter_segment_type(name: &str, start_ticks: i64, runtime_ticks: Option<i64>) -> Option<&'static str> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();

    if lower.contains("previously on") || words.contains(&"recap") {
        return Some("Recap");
    }
    if lower.contains("next time")
        || lower.contains("sneak peek")
        || lower.contains("coming up")
        || words.contains(&"preview")
    {
        return Some("Preview");
    }
    if words.contains(&"commercial") || lower.contains("ad break") || words.contains(&"sponsor") {
        return Some("Commercial");
    }
    let is_intro_name = words.contains(&"intro")
        || words.contains(&"opening")
        || words.contains(&"op")
        || lower.contains("opening credits")
        || lower.contains("title sequence")
        || words.contains(&"theme");
    if is_intro_name {
        let in_first_half = runtime_ticks
            .filter(|&rt| rt > 0)
            .map(|rt| start_ticks <= rt / 2)
            .unwrap_or(true);
        if in_first_half {
            return Some("Intro");
        }
    }
    let is_outro_name = words.contains(&"outro")
        || words.contains(&"ending")
        || words.contains(&"ed")
        || words.contains(&"credits")
        || lower.contains("end credits")
        || words.contains(&"closing");
    if is_outro_name {
        let in_second_half = runtime_ticks
            .filter(|&rt| rt > 0)
            .map(|rt| start_ticks >= rt / 2)
            .unwrap_or(true);
        if in_second_half {
            return Some("Outro");
        }
    }
    None
}

/// Derives Jellyfin `MediaSegmentDto` entries (Intro, Outro, Recap, Preview, Commercial)
/// from embedded MKV/MP4 chapter markers when no explicit DB segments are stored.
pub fn derive_segments_from_chapters(item: &jf_db::ItemRow) -> Vec<MediaSegmentDto> {
    let chapters = item.chapters();
    if chapters.is_empty() {
        return Vec::new();
    }
    let runtime = item.runtime_ticks;
    let mut segments = Vec::new();
    for (idx, ch) in chapters.iter().enumerate() {
        let Some(seg_type) = classify_chapter_segment_type(&ch.name, ch.start_position_ticks, runtime) else {
            continue;
        };
        let end_ticks = chapters
            .get(idx + 1)
            .map(|next| next.start_position_ticks)
            .or(runtime)
            .unwrap_or(ch.start_position_ticks + 90 * 10_000_000);
        if end_ticks > ch.start_position_ticks + 10_000_000 {
            segments.push(MediaSegmentDto {
                id: format!("{}-ch-{idx}", item.id),
                item_id: item.id.clone(),
                segment_type: seg_type.to_string(),
                start_ticks: ch.start_position_ticks,
                end_ticks,
            });
        }
    }
    segments
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SetMediaSegmentInput {
    #[serde(rename = "Type", alias = "type", alias = "segmentType")]
    segment_type: String,
    #[serde(alias = "startTicks")]
    start_ticks: i64,
    #[serde(alias = "endTicks")]
    end_ticks: i64,
}

async fn media_segments(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<QueryResult<MediaSegmentDto>>, ApiError> {
    // Clients call this on every playback: unknown and hidden items both get an empty list.
    let access = ItemAccess::for_user(&auth.user);
    let mut items = Vec::new();
    if let Some(item) = state.db.get_item_with_access(&item_id, access.as_ref()).await? {
        items = state.db.list_media_segments(&item.id).await?;
        if items.is_empty() {
            items = derive_segments_from_chapters(&item);
        }
    }
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn set_media_segments(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Json(body): Json<Vec<SetMediaSegmentInput>>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    // Admin-only: admins see every item.
    let _ = state
        .db
        .get_item_by_id(&item_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Item {item_id} not found")))?;
    let mut normalized = Vec::with_capacity(body.len());
    for s in body {
        let seg_type = match s.segment_type.trim().to_ascii_lowercase().as_str() {
            "intro" => "Intro",
            "outro" => "Outro",
            "recap" => "Recap",
            "preview" => "Preview",
            "commercial" => "Commercial",
            _ => continue,
        };
        if s.end_ticks > s.start_ticks && s.start_ticks >= 0 {
            normalized.push(MediaSegmentDto {
                id: jf_db::new_id(),
                item_id: jf_db::normalize_id(&item_id),
                segment_type: seg_type.to_string(),
                start_ticks: s.start_ticks,
                end_ticks: s.end_ticks,
            });
        }
    }
    state
        .db
        .replace_media_segments(&item_id, &normalized)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn item_lyrics(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<jf_metadata::LyricDto>, ApiError> {
    let item = state.get_accessible_item(&auth.user, &item_id).await?;
    let path_str = item
        .path
        .as_deref()
        .ok_or_else(|| ApiError::NotFound("Item has no path".into()))?;
    let lrc_path = FsPath::new(path_str).with_extension("lrc");
    let lrc_path = state
        .resolve_media_file(&lrc_path.to_string_lossy())
        .map_err(|_| ApiError::NotFound("No lyrics file found".into()))?;
    let content = tokio::fs::read_to_string(&lrc_path)
        .await
        .map_err(|_| ApiError::NotFound("No lyrics file found".into()))?;
    Ok(Json(parse_lrc_str(&content)))
}

async fn create_playlist(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<CreatePlaylistBody>,
) -> Result<Json<Value>, ApiError> {
    let pl = state
        .db
        .create_playlist(&body.name, &auth.user.id, &body.media_type, &body.ids)
        .await?;
    Ok(Json(json!({ "Id": pl.id })))
}

async fn get_playlist_items(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(playlist_id): Path<String>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let pl = state
        .db
        .get_playlist(&playlist_id)
        .await?
        .ok_or_else(|| ApiError::NotFound("Playlist not found".into()))?;
    if pl.owner_user_id != auth.user.id && !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let rows = state.db.get_items_by_ids(&pl.item_ids()).await?;
    let rows = state.filter_accessible(&auth.user, rows).await?;
    let items = hydrate_items(&state, &auth.user.id, auth.user.is_admin, &rows).await?;
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

async fn add_playlist_items(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(playlist_id): Path<String>,
    Query(q): Query<IdsQuery>,
) -> Result<StatusCode, ApiError> {
    let pl = state
        .db
        .get_playlist(&playlist_id)
        .await?
        .ok_or_else(|| ApiError::NotFound("Playlist not found".into()))?;
    if pl.owner_user_id != auth.user.id && !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let mut ids = pl.item_ids();
    for id in split_csv(q.ids) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    state.db.update_playlist_items(&pl.id, &ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_collection(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<CreateCollectionQuery>,
) -> Result<Json<Value>, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let col = state
        .db
        .create_collection(&q.name, &split_csv(q.ids))
        .await?;
    Ok(Json(json!({ "Id": col.id })))
}

async fn add_collection_items(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(collection_id): Path<String>,
    Query(q): Query<IdsQuery>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let col = state
        .db
        .get_collection(&collection_id)
        .await?
        .ok_or_else(|| ApiError::NotFound("Collection not found".into()))?;
    let mut ids = col.item_ids();
    for id in split_csv(q.ids) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    state.db.update_collection_items(&col.id, &ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jf_db::{ChapterInfo, ItemRow};

    #[test]
    fn derives_intro_outro_recap_and_preview_from_chapters() {
        let chapters = vec![
            ChapterInfo { start_position_ticks: 0, name: "Previously On".into() },
            ChapterInfo { start_position_ticks: 30 * 10_000_000, name: "Opening Credits".into() },
            ChapterInfo { start_position_ticks: 120 * 10_000_000, name: "Part 1".into() },
            ChapterInfo { start_position_ticks: 1300 * 10_000_000, name: "End Credits".into() },
            ChapterInfo { start_position_ticks: 1400 * 10_000_000, name: "Next Time".into() },
        ];
        let item = ItemRow {
            id: "ep1".into(),
            parent_id: None,
            library_id: "lib1".into(),
            item_type: "Episode".into(),
            name: "Ep 1".into(),
            sort_name: "ep 1".into(),
            original_title: None,
            overview: None,
            path: None,
            container: None,
            production_year: None,
            premiere_date: None,
            index_number: Some(1),
            parent_index_number: Some(1),
            series_id: None,
            series_name: None,
            season_id: None,
            album_id: None,
            album_name: None,
            artist_names_json: "[]".into(),
            genres_json: "[]".into(),
            studios_json: "[]".into(),
            people_json: "[]".into(),
            chapters_json: serde_json::to_string(&chapters).unwrap(),
            community_rating: None,
            official_rating: None,
            runtime_ticks: Some(1440 * 10_000_000),
            media_streams_json: "[]".into(),
            size_bytes: None,
            date_created: String::new(),
            date_modified: String::new(),
            ..Default::default()
        };

        let segs = derive_segments_from_chapters(&item);
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].segment_type, "Recap");
        assert_eq!(segs[0].end_ticks, 30 * 10_000_000);
        assert_eq!(segs[1].segment_type, "Intro");
        assert_eq!(segs[1].start_ticks, 30 * 10_000_000);
        assert_eq!(segs[1].end_ticks, 120 * 10_000_000);
        assert_eq!(segs[2].segment_type, "Outro");
        assert_eq!(segs[2].start_ticks, 1300 * 10_000_000);
        assert_eq!(segs[2].end_ticks, 1400 * 10_000_000);
        assert_eq!(segs[3].segment_type, "Preview");
        assert_eq!(segs[3].end_ticks, 1440 * 10_000_000);
    }
}
