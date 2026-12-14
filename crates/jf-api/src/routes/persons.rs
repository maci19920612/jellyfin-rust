//! People: `/Persons`, `/Persons/{name}`; person items are also served by `/Items/{id}`.

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use jf_db::{ItemAccess, PersonRow, UserRow};
use serde::Deserialize;

use crate::dto::{BaseItemDto, QueryResult};
use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Persons", get(list_persons))
        .route("/Persons/{name}", get(get_person_by_name))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct PersonsQuery {
    #[serde(alias = "SearchTerm")]
    search_term: Option<String>,
    #[serde(alias = "StartIndex")]
    start_index: Option<i64>,
    #[serde(alias = "Limit")]
    limit: Option<i64>,
}

/// People who appear in an item the user may see.
#[utoipa::path(
    get,
    path = "/Persons",
    tag = "Filters",
    params(
        PersonsQuery,
    ),
    responses(
        (status = 200, description = "Success", body = QueryResult<BaseItemDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn list_persons(
    auth: AuthUser,
    State(state): State<AppState>,
    Query(q): Query<PersonsQuery>,
) -> Result<Json<QueryResult<BaseItemDto>>, ApiError> {
    let access = ItemAccess::for_user(&auth.user);
    let start = q.start_index.unwrap_or(0).max(0);
    let (rows, total) = state
        .db
        .list_persons(q.search_term.as_deref(), start, q.limit.map(|l| l.clamp(0, 1000)), access.as_ref())
        .await?;
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let items = rows.iter().map(|p| BaseItemDto::from_person(p, &server_id)).collect();
    Ok(Json(QueryResult { items, total_record_count: total, start_index: start }))
}

#[utoipa::path(
    get,
    path = "/Persons/{name}",
    tag = "Filters",
    summary = "Get a person by name",
    params(
        ("name" = String, Path, description = "Person name"),
    ),
    responses(
        (status = 200, description = "Success", body = BaseItemDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn get_person_by_name(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<BaseItemDto>, ApiError> {
    let person = state.db.get_person_by_name(&name).await?;
    let person = visible(&state, &auth.user, person).await?.ok_or_else(|| ApiError::NotFound(format!("Person {name} not found")))?;
    Ok(Json(person_dto(&state, &person).await?))
}

/// The person, if the user may see an item they appear in.
pub async fn visible(state: &AppState, user: &UserRow, person: Option<PersonRow>) -> Result<Option<PersonRow>, ApiError> {
    let Some(person) = person else { return Ok(None) };
    let access = ItemAccess::for_user(user);
    Ok(state.db.person_visible(&person.id, access.as_ref()).await?.then_some(person))
}

/// The person as an item, with links to other sites. The first time a person is shown, the
/// providers are asked about them in the background.
pub async fn person_dto(state: &AppState, person: &PersonRow) -> Result<BaseItemDto, ApiError> {
    if person.last_refreshed.is_none() {
        state.db.mark_person_refreshed(&person.id).await?;
        let (state, id) = (state.clone(), person.id.clone());
        tokio::spawn(async move {
            let opts = crate::refresh::RefreshOptions { full_refresh: false, replace_images: false };
            if let Err(e) = crate::refresh::refresh_person(&state, &id, opts).await {
                tracing::warn!(person = %id, error = %e, "person metadata not fetched");
            }
        });
    }
    let server_id = state.db.get_config("server_id").await?.unwrap_or_default();
    let mut dto = BaseItemDto::from_person(person, &server_id);
    let plugins = state.plugins.active().await;
    dto.external_urls = crate::external_urls::external_urls(&BaseItemDto::person_row(person), None, &plugins);
    Ok(dto)
}
