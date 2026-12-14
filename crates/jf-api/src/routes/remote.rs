//! Identify: search every provider for an item (`POST /Items/RemoteSearch/{Type}`) and apply
//! the chosen match (`POST /Items/RemoteSearch/Apply/{itemId}`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::future::{join_all, BoxFuture, FutureExt};
use jf_metadata::{MusicBrainzProvider, TmdbProvider};
use jf_plugin_sdk::{ImageType, ItemKind, SearchParams};
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::extractors::{AuthUser, MediaAuth};
use crate::providers::{self, Builtin, Source, SourceId};
use crate::refresh::RefreshOptions;
use crate::state::AppState;

/// How long one provider may take to answer a search.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);

/// One provider's search, still running.
type Search<'a> = BoxFuture<'a, Result<Vec<RemoteSearchResultDto>, String>>;

/// How long the image picker may download a URL it offered.
const OFFER_TTL: Duration = Duration::from_secs(60 * 60);

/// The offered-images bucket of search results' posters.
const SEARCH_RESULTS: &str = "remote-search";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Items/RemoteSearch/Apply/{item_id}", post(apply))
        .route("/Items/RemoteSearch/Image", get(remote_image_proxy))
        .route("/Items/RemoteSearch/{kind}", post(search))
        .route("/Items/{item_id}/RemoteImages", get(list_remote_images))
        .route("/Items/{item_id}/RemoteImages/Providers", get(remote_image_providers))
        .route("/Items/{item_id}/RemoteImages/Download", post(download_remote_image))
}

/// The image URLs offered for each item in the last hour: the image picker downloads only
/// these, so it cannot be pointed at arbitrary addresses.
#[derive(Default)]
pub struct OfferedImages {
    offered: Mutex<HashMap<String, (Instant, HashSet<String>)>>,
}

impl OfferedImages {
    pub fn offer(&self, item_id: &str, urls: impl IntoIterator<Item = String>) {
        let mut offered = self.offered.lock().unwrap();
        offered.retain(|_, (at, _)| at.elapsed() < OFFER_TTL);
        let entry = offered.entry(jf_db::normalize_id(item_id)).or_insert_with(|| (Instant::now(), HashSet::new()));
        entry.0 = Instant::now();
        entry.1.extend(urls);
    }

    /// Whether `url` was offered for any item, or in a search result, in the last hour.
    pub fn was_offered_anywhere(&self, url: &str) -> bool {
        let offered = self.offered.lock().unwrap();
        offered.values().any(|(at, urls)| at.elapsed() < OFFER_TTL && urls.contains(url))
    }

    pub fn was_offered(&self, item_id: &str, url: &str) -> bool {
        let offered = self.offered.lock().unwrap();
        offered
            .get(&jf_db::normalize_id(item_id))
            .is_some_and(|(at, urls)| at.elapsed() < OFFER_TTL && urls.contains(url))
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct SearchBody {
    #[serde(default, alias = "searchInfo")]
    search_info: SearchInfo,
    /// The item being identified: its library's provider settings apply.
    #[serde(default, alias = "itemId")]
    item_id: Option<String>,
    /// Only this provider.
    #[serde(default, alias = "searchProviderName")]
    search_provider_name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct SearchInfo {
    #[serde(default, alias = "name")]
    name: String,
    #[serde(default, alias = "year")]
    year: Option<i32>,
    #[serde(default, alias = "providerIds")]
    provider_ids: BTreeMap<String, String>,
}

/// One match, as Jellyfin's `RemoteSearchResult`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct RemoteSearchResultDto {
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_ids: BTreeMap<String, String>,
    #[serde(default)]
    pub search_provider_name: String,
}

impl RemoteSearchResultDto {
    fn from_builtin(r: jf_metadata::RemoteSearchResult) -> Self {
        RemoteSearchResultDto {
            name: r.name,
            production_year: r.production_year,
            premiere_date: None,
            overview: r.overview,
            image_url: r.image_url,
            provider_ids: r.provider_ids.into_iter().collect(),
            search_provider_name: r.search_provider_name,
        }
    }

    fn from_plugin(r: jf_plugin_sdk::RemoteSearchResult, provider: &str) -> Self {
        RemoteSearchResultDto {
            name: r.name,
            production_year: r.production_year,
            premiere_date: r.premiere_date,
            overview: r.overview,
            image_url: r.image_url,
            provider_ids: r.provider_ids,
            search_provider_name: provider.to_owned(),
        }
    }
}

/// The metadata providers to search for `kind`: the item's library's enabled ones, in its
/// order, or (without an item) every built-in and active plugin that knows the kind.
async fn search_sources(state: &AppState, library: Option<&jf_db::LibraryRow>, kind: ItemKind) -> Vec<Source> {
    match library {
        Some(library) => providers::metadata_sources(state, library, kind).await,
        None => {
            let collection_type = if matches!(kind, ItemKind::Movie | ItemKind::BoxSet) { "movies" } else { "tvshows" };
            let available = providers::available_metadata(state, collection_type).await;
            providers::select_sources(&available.default_order, &[], &available.sources, kind)
        }
    }
}

/// Searches the providers concurrently; a provider that fails or takes longer than 30 s adds
/// nothing. Results keep the providers' order.
#[utoipa::path(
    post,
    path = "/Items/RemoteSearch/{kind}",
    tag = "RemoteSearch",
    params(
        ("kind" = String, Path, description = "Item kind to search for, such as Movie or Series"),
    ),
    request_body = SearchBody,
    responses(
        (status = 200, description = "Success", body = Vec<RemoteSearchResultDto>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn search(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(kind): Path<String>,
    Json(body): Json<SearchBody>,
) -> Result<Json<Vec<RemoteSearchResultDto>>, ApiError> {
    // Searches use the server's provider keys and only lead to Apply, which is admin-only.
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let library = match &body.item_id {
        Some(id) if !id.trim().is_empty() => {
            let item = state.get_accessible_item(&auth.user, id).await;
            match item {
                Ok(item) => state.db.get_library(&item.library_id).await?,
                // A person, or an item the user cannot see: search without library settings.
                Err(ApiError::NotFound(_)) => None,
                Err(e) => return Err(e),
            }
        }
        _ => None,
    };
    let wanted = body.search_provider_name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    let allowed = |name: &str| wanted.is_none_or(|w| w.eq_ignore_ascii_case(name));
    let info = &body.search_info;
    let tmdb = || TmdbProvider::with_optional_key(state.tmdb_api_key.as_deref());

    let mut searches: Vec<(String, Search<'_>)> = Vec::new();
    match kind.to_ascii_lowercase().as_str() {
        "musicartist" | "musicalbum" => {
            if allowed("MusicBrainz") {
                let album = kind.eq_ignore_ascii_case("musicalbum");
                let name = info.name.clone();
                searches.push((
                    "MusicBrainz".into(),
                    async move {
                        let mb = MusicBrainzProvider::new();
                        let found = if album { mb.search_album(&name).await } else { mb.search_artist(&name).await };
                        found.map(|r| r.into_iter().map(RemoteSearchResultDto::from_builtin).collect()).map_err(|e| e.to_string())
                    }
                    .boxed(),
                ));
            }
        }
        other => {
            let item_kind = match other {
                "movie" => ItemKind::Movie,
                "series" => ItemKind::Series,
                "person" => ItemKind::Person,
                "boxset" => ItemKind::BoxSet,
                _ => return Err(ApiError::NotFound(format!("No remote search for {kind}"))),
            };
            let language = state.db.get_config("metadata_language").await?.unwrap_or_else(|| "en".into());
            for source in search_sources(&state, library.as_ref(), item_kind).await {
                if !allowed(&source.name) {
                    continue;
                }
                let (name, year) = (info.name.clone(), info.year);
                let search: Search<'_> = match (&source.id, item_kind) {
                    (SourceId::Builtin(Builtin::Tmdb), ItemKind::Movie) => {
                        let provider = tmdb();
                        async move { provider.search_movie(&name, year).await.map(map_builtin).map_err(|e| e.to_string()) }.boxed()
                    }
                    (SourceId::Builtin(Builtin::Tmdb), ItemKind::Series) => {
                        let provider = tmdb();
                        async move { provider.search_series(&name, year).await.map(map_builtin).map_err(|e| e.to_string()) }.boxed()
                    }
                    (SourceId::Builtin(_), _) => continue,
                    (SourceId::Plugin(id), _) => {
                        let params = SearchParams {
                            kind: item_kind,
                            name,
                            year,
                            provider_ids: info.provider_ids.clone(),
                            language: language.clone(),
                        };
                        let (state, id, provider) = (state.clone(), id.clone(), source.name.clone());
                        async move {
                            state
                                .plugins
                                .search(&id, params)
                                .await
                                .map(|r| r.into_iter().map(|r| RemoteSearchResultDto::from_plugin(r, &provider)).collect())
                                .map_err(|e| e.to_string())
                        }
                        .boxed()
                    }
                };
                searches.push((source.name.clone(), search));
            }
        }
    }

    let answers = join_all(searches.into_iter().map(|(name, search)| async move {
        match tokio::time::timeout(SEARCH_TIMEOUT, search).await {
            Ok(Ok(results)) => results,
            Ok(Err(e)) => {
                tracing::warn!(provider = %name, error = %e, "remote search failed");
                Vec::new()
            }
            Err(_) => {
                tracing::warn!(provider = %name, "remote search timed out");
                Vec::new()
            }
        }
    }))
    .await;
    let results: Vec<RemoteSearchResultDto> = answers.into_iter().flatten().collect();
    state.offered_images.offer(SEARCH_RESULTS, results.iter().filter_map(|r| r.image_url.clone()));
    Ok(Json(results))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct ProxyQuery {
    #[serde(default, alias = "ImageUrl")]
    image_url: String,
}

/// The image type of downloaded bytes, from their first bytes.
fn image_content_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

/// A remote image the server offered in the last hour (a search result's poster, an image in
/// the picker), served from the server so the page needs no outside image sources.
#[utoipa::path(
    get,
    path = "/Items/RemoteSearch/Image",
    tag = "RemoteSearch",
    params(
        ProxyQuery,
    ),
    responses(
        (status = 200, description = "Success", content_type = "image/*"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
async fn remote_image_proxy(
    auth: MediaAuth,
    State(state): State<AppState>,
    Query(q): Query<ProxyQuery>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    if !auth.images_user(&state).await?.is_admin {
        return Err(ApiError::Forbidden);
    }
    let url = q.image_url.trim();
    if !state.offered_images.was_offered_anywhere(url) {
        return Err(ApiError::BadRequest("this image was not offered".into()));
    }
    let bytes = state.image_fetcher.fetch(url).await?;
    let content_type = image_content_type(&bytes).ok_or_else(|| ApiError::BadGateway("not an image".into()))?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, content_type),
            (axum::http::header::CACHE_CONTROL, "private, max-age=3600"),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

fn map_builtin(results: Vec<jf_metadata::RemoteSearchResult>) -> Vec<RemoteSearchResultDto> {
    results.into_iter().map(RemoteSearchResultDto::from_builtin).collect()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct ApplyQuery {
    #[serde(default, alias = "ReplaceAllImages")]
    replace_all_images: Option<bool>,
}

/// Gives the item the chosen match's provider ids (replacing its own) and refreshes it fully,
/// so its metadata comes from the match.
#[utoipa::path(
    post,
    path = "/Items/RemoteSearch/Apply/{item_id}",
    tag = "RemoteSearch",
    params(
        ("item_id" = String, Path, description = "Item id"),
        ApplyQuery,
    ),
    request_body = RemoteSearchResultDto,
    responses(
        (status = 204, description = "Success"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn apply(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<ApplyQuery>,
    Json(chosen): Json<RemoteSearchResultDto>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    let mut ids = BTreeMap::new();
    for (key, value) in &chosen.provider_ids {
        let key = key.trim();
        if key.is_empty() || key.len() > 50 || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(ApiError::BadRequest(format!("invalid provider id key {key:?}")));
        }
        let value = value.trim();
        if value.len() > 200 {
            return Err(ApiError::BadRequest(format!("provider id {key} is too long")));
        }
        if !value.is_empty() {
            ids.insert(key.to_owned(), value.to_owned());
        }
    }
    let opts = RefreshOptions { full_refresh: true, replace_images: q.replace_all_images.unwrap_or(true) };
    if let Some(mut item) = state.db.get_item_by_id(&item_id).await? {
        item.set_provider_ids(&ids);
        state.db.upsert_item(&item).await?;
        crate::refresh::refresh_item(&state, &item.id, opts).await?;
    } else if let Some(mut person) = state.db.get_person(&item_id).await? {
        person.provider_ids_json = serde_json::to_string(&ids).unwrap_or_else(|_| "{}".into());
        state.db.update_person_metadata(&person).await?;
        crate::refresh::refresh_person(&state, &person.id, opts).await?;
    } else {
        return Err(ApiError::NotFound(format!("Item {item_id} not found")));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct ImageProviderInfo {
    name: String,
    supported_images: Vec<&'static str>,
}

/// The image types a provider can offer.
fn supported_images(source: &Source) -> Vec<&'static str> {
    match source.id {
        SourceId::Builtin(Builtin::Tmdb) => vec!["Primary", "Backdrop"],
        SourceId::Builtin(Builtin::TvMaze) => vec!["Primary"],
        SourceId::Builtin(_) => Vec::new(),
        SourceId::Plugin(_) => vec!["Primary", "Backdrop", "Banner", "Logo", "Art", "Thumb"],
    }
}

/// What the image picker works on: an item, or a person (who has a photo only).
enum PickerTarget {
    Item(Box<jf_db::ItemRow>),
    Person(Box<jf_db::PersonRow>),
}

/// The admin's item or person.
async fn picker_target(auth: &AuthUser, state: &AppState, id: &str) -> Result<PickerTarget, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    match state.get_accessible_item(&auth.user, id).await {
        Ok(item) => Ok(PickerTarget::Item(Box::new(item))),
        Err(ApiError::NotFound(msg)) => match state.db.get_person(id).await? {
            Some(person) => Ok(PickerTarget::Person(Box::new(person))),
            None => Err(ApiError::NotFound(msg)),
        },
        Err(e) => Err(e),
    }
}

/// The providers the item's library uses for images that can offer remote images.
#[utoipa::path(
    get,
    path = "/Items/{item_id}/RemoteImages/Providers",
    tag = "RemoteSearch",
    params(
        ("item_id" = String, Path, description = "Item id"),
    ),
    responses(
        (status = 200, description = "Success", body = Vec<ImageProviderInfo>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn remote_image_providers(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
) -> Result<Json<Vec<ImageProviderInfo>>, ApiError> {
    let item = match picker_target(&auth, &state, &item_id).await? {
        PickerTarget::Item(item) => *item,
        PickerTarget::Person(_) => {
            let providers = state
                .plugins
                .active()
                .await
                .iter()
                .filter(|p| p.supports(jf_plugin_sdk::Capability::Images, ItemKind::Person))
                .map(|p| ImageProviderInfo { name: p.provider_name.clone(), supported_images: vec!["Primary"] })
                .collect();
            return Ok(Json(providers));
        }
    };
    let (Some(kind), Some(library)) = (ItemKind::parse(&item.item_type), state.db.get_library(&item.library_id).await?) else {
        return Ok(Json(Vec::new()));
    };
    let providers = providers::image_sources(&state, &library, kind)
        .await
        .iter()
        .map(|s| ImageProviderInfo { name: s.name.clone(), supported_images: supported_images(s) })
        .filter(|p| !p.supported_images.is_empty())
        .collect();
    Ok(Json(providers))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct RemoteImagesQuery {
    #[serde(default, alias = "Type")]
    r#type: Option<String>,
    #[serde(default, alias = "ProviderName")]
    provider_name: Option<String>,
    #[serde(default, alias = "IncludeAllLanguages")]
    include_all_languages: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct RemoteImageInfo {
    provider_name: String,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    thumbnail_url: Option<String>,
    #[serde(rename = "Type")]
    image_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    community_rating: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vote_count: Option<u32>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct RemoteImagesResult {
    images: Vec<RemoteImageInfo>,
    total_record_count: usize,
    providers: Vec<String>,
}

/// The images the item's providers offer, of `Type` and from `ProviderName` when given; in the
/// metadata language or without text unless `IncludeAllLanguages`. The URLs are remembered for
/// the download that may follow.
#[utoipa::path(
    get,
    path = "/Items/{item_id}/RemoteImages",
    tag = "RemoteSearch",
    params(
        ("item_id" = String, Path, description = "Item id"),
        RemoteImagesQuery,
    ),
    responses(
        (status = 200, description = "Success", body = RemoteImagesResult),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn list_remote_images(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<RemoteImagesQuery>,
) -> Result<Json<RemoteImagesResult>, ApiError> {
    let target = picker_target(&auth, &state, &item_id).await?;
    let wanted_type = match q.r#type.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => Some(ImageType::parse(t).ok_or_else(|| ApiError::BadRequest(format!("unknown image type {t}")))?),
        None => None,
    };
    let wanted_provider = q.provider_name.as_deref().map(str::trim).filter(|p| !p.is_empty());
    let language = state.db.get_config("metadata_language").await?.unwrap_or_else(|| "en".into());
    let all_languages = q.include_all_languages.unwrap_or(false);

    let (target_id, offered) = match &target {
        PickerTarget::Item(item) => (item.id.clone(), crate::refresh::remote_images(&state, item).await?),
        PickerTarget::Person(person) => (person.id.clone(), crate::refresh::person_remote_images(&state, person, &language).await),
    };
    let mut providers: Vec<String> = Vec::new();
    for (name, _) in &offered {
        if !providers.contains(name) {
            providers.push(name.clone());
        }
    }
    let language_ok = |l: Option<&str>| match l.map(str::trim).filter(|l| !l.is_empty()) {
        None => true,
        Some(l) => all_languages || l.eq_ignore_ascii_case(&language) || l.split('-').next().is_some_and(|p| p.eq_ignore_ascii_case(&language)),
    };
    let images: Vec<RemoteImageInfo> = offered
        .into_iter()
        .filter(|(name, _)| wanted_provider.is_none_or(|w| w.eq_ignore_ascii_case(name)))
        .filter(|(_, i)| wanted_type.is_none_or(|t| i.image_type == t))
        .filter(|(_, i)| language_ok(i.language.as_deref()))
        .map(|(name, i)| RemoteImageInfo {
            provider_name: name,
            url: i.url,
            thumbnail_url: None,
            image_type: i.image_type.as_str(),
            language: i.language,
            width: i.width,
            height: i.height,
            community_rating: i.community_rating,
            vote_count: i.vote_count,
        })
        .collect();
    state.offered_images.offer(&target_id, images.iter().map(|i| i.url.clone()));
    Ok(Json(RemoteImagesResult { total_record_count: images.len(), images, providers }))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct DownloadQuery {
    #[serde(default, alias = "Type")]
    r#type: String,
    #[serde(default, alias = "ImageUrl")]
    image_url: String,
}

/// Downloads an image the picker offered for this item in the last hour and makes it the
/// item's image of that type.
#[utoipa::path(
    post,
    path = "/Items/{item_id}/RemoteImages/Download",
    tag = "RemoteSearch",
    params(
        ("item_id" = String, Path, description = "Item id"),
        DownloadQuery,
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn download_remote_image(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    Query(q): Query<DownloadQuery>,
) -> Result<StatusCode, ApiError> {
    let target = picker_target(&auth, &state, &item_id).await?;
    let image_type = ImageType::parse(q.r#type.trim()).ok_or_else(|| ApiError::BadRequest(format!("unknown image type {}", q.r#type)))?;
    let id = match &target {
        PickerTarget::Item(item) => item.id.clone(),
        PickerTarget::Person(_) if image_type != ImageType::Primary => {
            return Err(ApiError::BadRequest("a person has a photo only".into()));
        }
        PickerTarget::Person(person) => person.id.clone(),
    };
    let url = q.image_url.trim();
    if !state.offered_images.was_offered(&id, url) {
        return Err(ApiError::BadRequest("this image was not offered for the item".into()));
    }
    let bytes = state.image_fetcher.fetch(url).await?;
    let stored = match target {
        PickerTarget::Item(item) => crate::refresh::store_image(&state, &item.id, image_type, &bytes).await,
        PickerTarget::Person(mut person) => match crate::refresh::store_person_photo(&state, &person.id, &bytes).await {
            Some(path) => {
                person.primary_image_path = Some(path);
                state.db.update_person_metadata(&person).await?;
                true
            }
            None => false,
        },
    };
    if !stored {
        return Err(ApiError::Internal(anyhow::anyhow!("the image could not be stored")));
    }
    crate::routes::metadata::clear_resized_images(&state, &id).await;
    Ok(StatusCode::NO_CONTENT)
}
