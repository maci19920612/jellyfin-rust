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
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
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
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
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
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct SearchHintsQuery {
    #[serde(alias = "SearchTerm")]
    search_term: Option<String>,
    #[serde(alias = "Limit")]
    limit: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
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
#[derive(utoipa::ToSchema)]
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
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct IdsQuery {
    ids: Option<String>,
}

#[derive(Debug, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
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

    let mut dtos: Vec<BaseItemDto> = rows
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
    crate::segments::mark_has_segments(state, rows, &mut dtos).await?;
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

#[utoipa::path(
    get,
    path = "/Items",
    tag = "Items",
    summary = "Query items",
    params(
        ItemsQueryParams,
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn query_items(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(params): Query<ItemsQueryParams>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    run_item_query(&state, &auth.user, params).await
}

#[utoipa::path(
    get,
    path = "/Users/{user_id}/Items",
    tag = "Items",
    summary = "Query items",
    params(
        ("user_id" = String, Path, description = "User id"),
        ItemsQueryParams,
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn query_items_for_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(_user_id): Path<String>,
    Query(params): Query<ItemsQueryParams>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    run_item_query(&state, &auth.user, params).await
}

#[utoipa::path(
    get,
    path = "/Items/{item_id}/Similar",
    tag = "Items",
    summary = "Similar items",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ItemsQueryParams,
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/UserItems/Resume",
    tag = "Items",
    summary = "Items to resume",
    params(
        ItemsQueryParams,
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/Users/{user_id}/Items/Resume",
    tag = "Items",
    summary = "Items to resume",
    params(
        ("user_id" = String, Path, description = "User id"),
        ItemsQueryParams,
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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
    crate::segments::mark_has_segments(state, std::slice::from_ref(&item), std::slice::from_mut(&mut dto)).await?;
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

#[utoipa::path(
    get,
    path = "/Items/{item_id}",
    tag = "Items",
    summary = "Get an item",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = BaseItemDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn get_item(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<BaseItemDto>, ApiError> {
    fetch_single_item(&state, &auth.user, &item_id).await
}

#[utoipa::path(
    get,
    path = "/Users/{user_id}/Items/{item_id}",
    tag = "Items",
    summary = "Get an item",
    params(
        ("user_id" = String, Path, description = "User id"),
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = BaseItemDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn get_item_for_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path((_user_id, item_id)): Path<(String, String)>,
) -> Result<Json<BaseItemDto>, ApiError> {
    fetch_single_item(&state, &auth.user, &item_id).await
}

#[derive(Debug, Default, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct DeleteItemQuery {
    /// jellyfin-rust's own: take the item out of the library and leave its files on disk.
    #[serde(default, alias = "keepFiles", rename = "KeepFiles")]
    keep_files: bool,
}

#[utoipa::path(
    delete,
    path = "/Items/{item_id}",
    tag = "Items",
    summary = "Delete an item and its files",
    params(
        ("item_id" = String, Path, description = "Item id"),
        DeleteItemQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn delete_item(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<DeleteItemQuery>,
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
    if q.keep_files {
        crate::media_delete::remove_item_keeping_files(&state, &item).await?;
    } else {
        crate::media_delete::delete_item_media(&state, &item).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/Items/Latest",
    tag = "Items",
    summary = "Latest items",
    params(
        LatestQueryParams,
    ),
    responses(
        (status = 200, description = "Success", body = Vec<BaseItemDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/Users/{user_id}/Items/Latest",
    tag = "Items",
    summary = "Latest items",
    params(
        ("user_id" = String, Path, description = "User id"),
        LatestQueryParams,
    ),
    responses(
        (status = 200, description = "Success", body = Vec<BaseItemDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn latest_items_for_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(_user_id): Path<String>,
    Query(params): Query<LatestQueryParams>,
) -> Result<Json<Vec<BaseItemDto>>, ApiError> {
    latest_items(auth, State(state), Query(params)).await
}

#[utoipa::path(
    get,
    path = "/Items/Counts",
    tag = "Items",
    summary = "Count items by type",
    responses(
        (status = 200, description = "Success", body = ItemCountsDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/Items/Filters",
    tag = "Items",
    summary = "List the filter values for items",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/Items/Filters2",
    tag = "Items",
    summary = "List the filter values for items",
    description = "Same as `GET /Items/Filters`.",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
#[allow(dead_code)]
fn item_filters_doc_alias_1() {}


#[utoipa::path(
    get,
    path = "/Search/Hints",
    tag = "Items",
    summary = "Search",
    params(
        SearchHintsQuery,
    ),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/Genres",
    tag = "Filters",
    summary = "List genres",
    responses(
        (status = 200, description = "Success", body = QueryResult<serde_json::Value>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/MusicGenres",
    tag = "Filters",
    summary = "List music genres",
    description = "Same as `GET /Genres`.",
    responses(
        (status = 200, description = "Success", body = QueryResult<serde_json::Value>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
#[allow(dead_code)]
fn list_genres_doc_alias_1() {}


#[utoipa::path(
    get,
    path = "/Studios",
    tag = "Filters",
    summary = "List studios",
    responses(
        (status = 200, description = "Success", body = QueryResult<serde_json::Value>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/Years",
    tag = "Filters",
    summary = "List years",
    responses(
        (status = 200, description = "Success", body = QueryResult<serde_json::Value>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/Artists",
    tag = "Filters",
    summary = "List artists",
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/Artists/AlbumArtists",
    tag = "Filters",
    summary = "List album artists",
    description = "Same as `GET /Artists`.",
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
#[allow(dead_code)]
fn list_artists_doc_alias_1() {}


#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct SetMediaSegmentInput {
    #[serde(rename = "Type", alias = "type", alias = "segmentType")]
    segment_type: Value,
    #[serde(alias = "startTicks")]
    start_ticks: i64,
    #[serde(alias = "endTicks")]
    end_ticks: i64,
}

/// `includeSegmentTypes`, repeated or comma-separated, as names or upstream numbers: `None`
/// without the parameter. Unknown values are left out.
fn include_segment_types(query: &[(String, String)]) -> Option<Vec<&'static str>> {
    let mut found = None;
    for (key, value) in query {
        if key.eq_ignore_ascii_case("includeSegmentTypes") {
            let types: &mut Vec<&'static str> = found.get_or_insert_with(Vec::new);
            types.extend(value.split(',').filter_map(crate::segments::parse_segment_type));
        }
    }
    found
}

#[utoipa::path(
    get,
    path = "/MediaSegments/{item_id}",
    tag = "MediaSegments",
    summary = "Get an item's media segments",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<MediaSegmentDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn media_segments(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(query): Query<Vec<(String, String)>>,
) -> Result<Json<QueryResult<MediaSegmentDto>>, ApiError> {
    // Clients call this on every playback: unknown and hidden items both get an empty list.
    let access = ItemAccess::for_user(&auth.user);
    let mut items = Vec::new();
    if let Some(item) = state.db.get_item_with_access(&item_id, access.as_ref()).await? {
        items = crate::segments::item_segments(&state, &item).await?;
        if let Some(types) = include_segment_types(&query) {
            items.retain(|s| types.contains(&s.segment_type.as_str()));
        }
    }
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}

/// Replaces the segments set through this endpoint (those from providers and imports stay).
#[utoipa::path(
    post,
    path = "/MediaSegments/{item_id}",
    tag = "MediaSegments",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    request_body = Vec<SetMediaSegmentInput>,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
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
    let item = state
        .db
        .get_item_by_id(&item_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Item {item_id} not found")))?;
    let mut normalized: Vec<MediaSegmentDto> = Vec::with_capacity(body.len());
    for s in body {
        let raw = match &s.segment_type {
            Value::String(name) => name.clone(),
            Value::Number(n) => n.to_string(),
            _ => continue,
        };
        let Some(seg_type) = crate::segments::parse_segment_type(&raw) else {
            continue;
        };
        if s.end_ticks > s.start_ticks && s.start_ticks >= 0 {
            let id = crate::segments::segment_id(&item.id, crate::segments::API_PROVIDER, seg_type, s.start_ticks, s.end_ticks);
            if normalized.iter().any(|n| n.id == id) {
                continue;
            }
            normalized.push(MediaSegmentDto {
                id,
                item_id: item.id.clone(),
                segment_type: seg_type.to_string(),
                start_ticks: s.start_ticks,
                end_ticks: s.end_ticks,
            });
        }
    }
    state
        .db
        .replace_provider_segments(&item.id, crate::segments::API_PROVIDER, &normalized)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/Audio/{item_id}/Lyrics",
    tag = "Items",
    summary = "Get an item's lyrics",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = jf_metadata::LyricDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    post,
    path = "/Playlists",
    tag = "Playlists",
    summary = "Create a playlist",
    request_body = CreatePlaylistBody,
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    get,
    path = "/Playlists/{playlist_id}/Items",
    tag = "Playlists",
    summary = "List a playlist's items",
    params(
        ("playlist_id" = String, Path, description = "Playlist id"),
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    post,
    path = "/Playlists/{playlist_id}/Items",
    tag = "Playlists",
    summary = "Add items to a playlist",
    params(
        ("playlist_id" = String, Path, description = "Playlist id"),
        IdsQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    post,
    path = "/Collections",
    tag = "Collections",
    summary = "Create a collection",
    params(
        CreateCollectionQuery,
    ),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    post,
    path = "/Collections/{collection_id}/Items",
    tag = "Collections",
    summary = "Add items to a collection",
    params(
        ("collection_id" = String, Path, description = "Collection id"),
        IdsQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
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
