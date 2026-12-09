//! Identify: search every provider for an item (`POST /Items/RemoteSearch/{Type}`) and apply
//! the chosen match (`POST /Items/RemoteSearch/Apply/{itemId}`).

use std::collections::BTreeMap;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use futures::future::{join_all, BoxFuture, FutureExt};
use jf_metadata::{MusicBrainzProvider, TmdbProvider};
use jf_plugin_sdk::{ItemKind, SearchParams};
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::providers::{self, Builtin, Source, SourceId};
use crate::refresh::RefreshOptions;
use crate::state::AppState;

/// How long one provider may take to answer a search.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);

/// One provider's search, still running.
type Search<'a> = BoxFuture<'a, Result<Vec<RemoteSearchResultDto>, String>>;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Items/RemoteSearch/Apply/{item_id}", post(apply))
        .route("/Items/RemoteSearch/{kind}", post(search))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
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
async fn search(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(kind): Path<String>,
    Json(body): Json<SearchBody>,
) -> Result<Json<Vec<RemoteSearchResultDto>>, ApiError> {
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
    Ok(Json(answers.into_iter().flatten().collect()))
}

fn map_builtin(results: Vec<jf_metadata::RemoteSearchResult>) -> Vec<RemoteSearchResultDto> {
    results.into_iter().map(RemoteSearchResultDto::from_builtin).collect()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplyQuery {
    #[serde(default, alias = "ReplaceAllImages")]
    replace_all_images: Option<bool>,
}

/// Gives the item the chosen match's provider ids (replacing its own) and refreshes it fully,
/// so its metadata comes from the match.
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
