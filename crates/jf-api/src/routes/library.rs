use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::{HeaderMap, StatusCode};
use jf_db::{ItemAccess, UserRow};
use serde::{Deserialize, Serialize};

use crate::client_ip::ClientIp;
use crate::dto::{BaseItemDto, LibraryOptionsDto, QueryResult, VirtualFolderInfoDto};
use crate::error::ApiError;
use crate::providers::{self, ProviderOptions};
use crate::extractors::{AuthUser, MaybeAuthUser};
use crate::segments::{self, SegmentOptions};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/Library/VirtualFolders",
            get(list_virtual_folders)
                .post(add_virtual_folder)
                .delete(remove_virtual_folder),
        )
        .route(
            "/Library/VirtualFolders/Paths",
            post(add_media_path).delete(remove_media_path),
        )
        .route("/Library/VirtualFolders/Name", post(rename_virtual_folder))
        .route("/Library/VirtualFolders/LibraryOptions", post(update_library_options))
        .route("/Libraries/AvailableOptions", get(available_options))
        .route(
            "/Library/VirtualFolders/RefreshMetadata",
            post(refresh_library_metadata),
        )
        .route("/Library/MediaFolders", get(user_views))
        .route("/Library/Refresh", post(refresh_library))
        .route("/UserViews", get(user_views))
        .route("/Users/{user_id}/Views", get(user_views_for_user))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct AddVirtualFolderQuery {
    #[serde(alias = "Name")]
    name: String,
    #[serde(alias = "CollectionType")]
    collection_type: Option<String>,
    #[serde(default, alias = "RefreshLibrary")]
    refresh_library: bool,
    #[serde(default, alias = "Paths")]
    paths: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct AddVirtualFolderBody {
    #[serde(default, alias = "libraryOptions")]
    library_options: Option<LibraryOptionsBody>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct LibraryOptionsBody {
    #[serde(default, alias = "pathInfos")]
    path_infos: Vec<PathInfoBody>,
    #[serde(flatten)]
    providers: ProviderOptions,
    #[serde(flatten)]
    segments: SegmentOptions,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct PathInfoBody {
    #[serde(alias = "path")]
    path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct RemoveVirtualFolderQuery {
    #[serde(alias = "Name")]
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct AddPathBody {
    #[serde(alias = "name")]
    name: String,
    #[serde(alias = "path")]
    path: Option<String>,
    #[serde(alias = "pathInfo")]
    path_info: Option<PathInfoBody>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct RemovePathQuery {
    #[serde(alias = "Name")]
    name: String,
    #[serde(alias = "Path")]
    path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct RenameQuery {
    #[serde(alias = "Name")]
    name: String,
    #[serde(alias = "NewName")]
    new_name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct RefreshLibraryMetadataQuery {
    #[serde(alias = "Name")]
    name: Option<String>,
    #[serde(default, alias = "ReplaceAllMetadata")]
    replace_all_metadata: bool,
    #[serde(default, alias = "ReplaceAllImages")]
    replace_all_images: bool,
}

#[utoipa::path(
    post,
    path = "/Library/VirtualFolders/RefreshMetadata",
    tag = "Library",
    summary = "Refresh a library's metadata",
    params(
        RefreshLibraryMetadataQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security((), ("token" = [])),
)]
async fn refresh_library_metadata(
    maybe_auth: MaybeAuthUser,
    client: ClientIp,
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(q): Query<RefreshLibraryMetadataQuery>,
) -> Result<StatusCode, ApiError> {
    require_admin_or_wizard(&state, &maybe_auth, &client, &headers).await?;
    let library_id = if let Some(ref name) = q.name {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            None
        } else {
            let libs = state.db.list_libraries().await?;
            let found = libs
                .into_iter()
                .find(|l| l.name.eq_ignore_ascii_case(trimmed))
                .ok_or_else(|| ApiError::NotFound(format!("Library '{trimmed}' not found")))?;
            Some(found.id)
        }
    } else {
        None
    };

    let full_refresh = q.replace_all_metadata;
    let replace_images = q.replace_all_images || full_refresh;
    state.trigger_metadata_refresh(library_id, full_refresh, replace_images);
    Ok(StatusCode::NO_CONTENT)
}

async fn require_admin_or_wizard(
    state: &AppState,
    maybe_auth: &MaybeAuthUser,
    client: &ClientIp,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let has_admin = state.db.list_users().await?.iter().any(|u| u.is_admin);
    if !has_admin && !state.db.is_startup_wizard_completed().await? {
        // Wizard branch: same access rule as the /Startup endpoints.
        return super::startup::require_setup_access(state, client, headers);
    }
    match &maybe_auth.0 {
        Some(auth) if auth.user.is_admin => Ok(()),
        Some(_) => Err(ApiError::Forbidden),
        None => Err(ApiError::Unauthorized),
    }
}

#[utoipa::path(
    get,
    path = "/Library/VirtualFolders",
    tag = "Library",
    summary = "List libraries",
    responses(
        (status = 200, description = "Success", body = Vec<VirtualFolderInfoDto>),
        (status = 403, description = "Not allowed"),
    ),
    security((), ("token" = [])),
)]
async fn list_virtual_folders(
    maybe_auth: MaybeAuthUser,
    client: ClientIp,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Result<Json<Vec<VirtualFolderInfoDto>>, ApiError> {
    require_admin_or_wizard(&state, &maybe_auth, &client, &headers).await?;
    let libs = state.db.list_libraries().await?;
    let mut out = Vec::with_capacity(libs.len());
    for lib in &libs {
        let mut dto = VirtualFolderInfoDto::from_row(lib);
        dto.library_options = Some(LibraryOptionsDto {
            providers: providers::effective_options(&state, lib).await,
            segments: SegmentOptions::from_library(lib).effective(),
        });
        out.push(dto);
    }
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct UpdateLibraryOptionsBody {
    #[serde(alias = "id")]
    id: String,
    #[serde(default, alias = "libraryOptions")]
    library_options: serde_json::Map<String, serde_json::Value>,
}

/// Stores a library's provider order and disabled providers, its trickplay switches and its
/// segment options (the rest of Jellyfin's library options is not kept). Options the body leaves
/// out keep their values.
#[utoipa::path(
    post,
    path = "/Library/VirtualFolders/LibraryOptions",
    tag = "Library",
    request_body = UpdateLibraryOptionsBody,
    responses(
        (status = 204, description = "Success"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn update_library_options(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<UpdateLibraryOptionsBody>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let library = state
        .db
        .get_library_by_id(&body.id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Library {} not found", body.id)))?;
    // The segment options the body names; `library_options_json` keeps those it leaves out.
    let segment_update: SegmentOptions =
        serde_json::from_value(serde_json::Value::Object(body.library_options.clone()))
            .map_err(|e| ApiError::BadRequest(format!("Invalid library options: {e}")))?;
    let providers = ProviderOptions::merged(&library, body.library_options).map_err(ApiError::BadRequest)?;
    let json = segments::library_options_json(&providers, segment_update, Some(&library))?;
    if !state.db.set_library_options(&library.id, &json).await? {
        return Err(ApiError::NotFound(format!("Library {} not found", body.id)));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Default, Deserialize)]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct AvailableOptionsQuery {
    #[serde(default, alias = "libraryContentType", rename = "LibraryContentType")]
    library_content_type: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct FetcherInfo {
    name: String,
    default_enabled: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct AvailableOptionsDto {
    metadata_fetchers: Vec<FetcherInfo>,
    image_fetchers: Vec<FetcherInfo>,
    media_segment_providers: Vec<FetcherInfo>,
}

/// The metadata and image providers a library of this type can use, in their default order.
#[utoipa::path(
    get,
    path = "/Libraries/AvailableOptions",
    tag = "Library",
    params(
        AvailableOptionsQuery,
    ),
    responses(
        (status = 200, description = "Success", body = AvailableOptionsDto),
        (status = 403, description = "Not allowed"),
    ),
    security((), ("token" = [])),
)]
async fn available_options(
    maybe_auth: MaybeAuthUser,
    client: ClientIp,
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(q): Query<AvailableOptionsQuery>,
) -> Result<Json<AvailableOptionsDto>, ApiError> {
    require_admin_or_wizard(&state, &maybe_auth, &client, &headers).await?;
    let kind = q.library_content_type.unwrap_or_default().to_ascii_lowercase();
    let fetchers = |order: Vec<String>| {
        order.into_iter().map(|name| FetcherInfo { name, default_enabled: true }).collect()
    };
    Ok(Json(AvailableOptionsDto {
        metadata_fetchers: fetchers(providers::available_metadata(&state, &kind).await.default_order),
        image_fetchers: fetchers(providers::available_images(&state, &kind).await.default_order),
        media_segment_providers: fetchers(segments::provider_names(&state).await),
    }))
}

#[utoipa::path(
    post,
    path = "/Library/VirtualFolders",
    tag = "Library",
    summary = "Add a library",
    params(
        AddVirtualFolderQuery,
    ),
    request_body = AddVirtualFolderBody,
    responses(
        (status = 204, description = "Success"),
        (status = 403, description = "Not allowed"),
    ),
    security((), ("token" = [])),
)]
async fn add_virtual_folder(
    maybe_auth: MaybeAuthUser,
    client: ClientIp,
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(q): Query<AddVirtualFolderQuery>,
    body: Option<Json<AddVirtualFolderBody>>,
) -> Result<StatusCode, ApiError> {
    require_admin_or_wizard(&state, &maybe_auth, &client, &headers).await?;
    let mut paths = Vec::new();
    if let Some(p) = q.paths {
        for part in p.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                let validated = state.validate_path_in_media_dir(trimmed)?;
                paths.push(validated.to_string_lossy().to_string());
            }
        }
    }
    let mut library_options = None;
    if let Some(Json(b)) = body
        && let Some(opts) = b.library_options
    {
        if opts.providers != ProviderOptions::default() || opts.segments != SegmentOptions::default() {
            library_options = Some(segments::library_options_json(&opts.providers, opts.segments, None)?);
        }
        for info in opts.path_infos {
            let trimmed = info.path.trim();
            if !trimmed.is_empty() {
                let validated = state.validate_path_in_media_dir(trimmed)?;
                let s = validated.to_string_lossy().to_string();
                if !paths.contains(&s) {
                    paths.push(s);
                }
            }
        }
    }

    let collection_type = q
        .collection_type
        .unwrap_or_else(|| "mixed".to_string())
        .to_ascii_lowercase();
    let library = state
        .db
        .create_library(q.name.trim(), &collection_type, &paths)
        .await?;
    if let Some(json) = library_options {
        state.db.set_library_options(&library.id, &json).await?;
    }

    if q.refresh_library {
        state.trigger_library_scan();
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/Library/VirtualFolders",
    tag = "Library",
    summary = "Remove a library",
    params(
        RemoveVirtualFolderQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 403, description = "Not allowed"),
    ),
    security((), ("token" = [])),
)]
async fn remove_virtual_folder(
    maybe_auth: MaybeAuthUser,
    client: ClientIp,
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(q): Query<RemoveVirtualFolderQuery>,
) -> Result<StatusCode, ApiError> {
    require_admin_or_wizard(&state, &maybe_auth, &client, &headers).await?;
    state.db.delete_library_by_name(&q.name).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Library/VirtualFolders/Paths",
    tag = "Library",
    summary = "Add a folder to a library",
    request_body = AddPathBody,
    responses(
        (status = 204, description = "Success"),
        (status = 400, description = "Bad request"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security((), ("token" = [])),
)]
async fn add_media_path(
    maybe_auth: MaybeAuthUser,
    client: ClientIp,
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<AddPathBody>,
) -> Result<StatusCode, ApiError> {
    require_admin_or_wizard(&state, &maybe_auth, &client, &headers).await?;
    let lib = state
        .db
        .get_library_by_name(&body.name)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Library '{}' not found", body.name)))?;
    let raw_path = body
        .path
        .or_else(|| body.path_info.map(|p| p.path))
        .ok_or_else(|| ApiError::BadRequest("Path is required".to_string()))?;
    let new_path = state
        .validate_path_in_media_dir(&raw_path)?
        .to_string_lossy()
        .to_string();
    let mut paths = lib.paths();
    if !paths.contains(&new_path) {
        paths.push(new_path);
        state.db.update_library_paths(&lib.id, &paths).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/Library/VirtualFolders/Paths",
    tag = "Library",
    summary = "Remove a folder from a library",
    params(
        RemovePathQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security((), ("token" = [])),
)]
async fn remove_media_path(
    maybe_auth: MaybeAuthUser,
    client: ClientIp,
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(q): Query<RemovePathQuery>,
) -> Result<StatusCode, ApiError> {
    require_admin_or_wizard(&state, &maybe_auth, &client, &headers).await?;
    let lib = state
        .db
        .get_library_by_name(&q.name)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Library '{}' not found", q.name)))?;
    let paths: Vec<String> = lib.paths().into_iter().filter(|p| p != &q.path).collect();
    state.db.update_library_paths(&lib.id, &paths).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Library/VirtualFolders/Name",
    tag = "Library",
    summary = "Rename a library",
    params(
        RenameQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security((), ("token" = [])),
)]
async fn rename_virtual_folder(
    maybe_auth: MaybeAuthUser,
    client: ClientIp,
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(q): Query<RenameQuery>,
) -> Result<StatusCode, ApiError> {
    require_admin_or_wizard(&state, &maybe_auth, &client, &headers).await?;
    let lib = state
        .db
        .get_library_by_name(&q.name)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Library '{}' not found", q.name)))?;
    state.db.rename_library(&lib.id, &q.new_name).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/Library/Refresh",
    tag = "Library",
    summary = "Scan all libraries",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = [])),
)]
async fn refresh_library(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state.trigger_library_scan();
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/Library/MediaFolders",
    tag = "Library",
    summary = "List the user's libraries",
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn user_views(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    build_views(&state, &auth.user).await
}

#[utoipa::path(
    get,
    path = "/UserViews",
    tag = "UserLibrary",
    summary = "List the user's libraries",
    description = "Same as `GET /Library/MediaFolders`.",
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
#[allow(dead_code)]
fn user_views_doc_alias_1() {}


#[utoipa::path(
    get,
    path = "/Users/{user_id}/Views",
    tag = "UserLibrary",
    summary = "List the user's libraries",
    params(
        ("user_id" = String, Path, description = "User id"),
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn user_views_for_user(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(_user_id): Path<String>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    build_views(&state, &auth.user).await
}

/// The libraries `user` may access, as view items.
async fn build_views(
    state: &AppState,
    user: &UserRow,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let access = ItemAccess::for_user(user);
    let libs = state.db.list_libraries().await?;
    let items: Vec<BaseItemDto> = libs
        .iter()
        .filter(|l| access.as_ref().is_none_or(|a| a.allows_library(&l.id)))
        .map(|l| BaseItemDto::from_library_view(l, &server_id, user.is_admin))
        .collect();
    let total = items.len() as i64;
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: 0,
    }))
}
