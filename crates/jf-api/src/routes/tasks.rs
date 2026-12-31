use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::StatusCode;

use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;
use crate::tasks::TaskInfoDto;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/ScheduledTasks", get(list_tasks))
        .route("/ScheduledTasks/{task_id}", get(get_task))
        .route("/ScheduledTasks/Running/{task_id}", post(start_task).delete(stop_task))
}

#[utoipa::path(
    get,
    path = "/ScheduledTasks",
    tag = "ScheduledTasks",
    summary = "List scheduled tasks",
    responses(
        (status = 200, description = "Success", body = Vec<TaskInfoDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn list_tasks(
    _auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<TaskInfoDto>>, ApiError> {
    state.sync_plugin_tasks().await;
    Ok(Json(state.tasks.list().await))
}

#[utoipa::path(
    get,
    path = "/ScheduledTasks/{task_id}",
    tag = "ScheduledTasks",
    summary = "Get a scheduled task",
    params(
        ("task_id" = String, Path, description = "Task id"),
    ),
    responses(
        (status = 200, description = "Success", body = TaskInfoDto),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn get_task(
    _auth: AuthUser,
    State(state): State<AppState>,
    Path(task_id): Path<String>,
) -> Result<Json<TaskInfoDto>, ApiError> {
    state.sync_plugin_tasks().await;
    let task = state
        .tasks
        .get(&task_id)
        .await
        .ok_or_else(|| ApiError::NotFound(format!("Task {task_id} not found")))?;
    Ok(Json(task))
}

#[utoipa::path(
    post,
    path = "/ScheduledTasks/Running/{task_id}",
    tag = "ScheduledTasks",
    summary = "Start a scheduled task",
    params(
        ("task_id" = String, Path, description = "Task id"),
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn start_task(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(task_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state.sync_plugin_tasks().await;
    if state.tasks.get(&task_id).await.is_none() {
        return Err(ApiError::NotFound(format!("Task {task_id} not found")));
    }
    state
        .start_scheduled_task(&task_id, jf_library::ScanKind::Manual)
        .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Stops a running task. Only the trickplay task can be stopped; for the others this does
/// nothing.
#[utoipa::path(
    delete,
    path = "/ScheduledTasks/Running/{task_id}",
    tag = "ScheduledTasks",
    params(
        ("task_id" = String, Path, description = "Task id"),
    ),
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn stop_task(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(task_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !auth.user.is_admin {
        return Err(ApiError::Forbidden);
    }
    state.sync_plugin_tasks().await;
    if state.tasks.get(&task_id).await.is_none() {
        return Err(ApiError::NotFound(format!("Task {task_id} not found")));
    }
    if task_id == crate::trickplay::TASK_ID {
        state.trickplay.cancel();
    }
    Ok(StatusCode::NO_CONTENT)
}
