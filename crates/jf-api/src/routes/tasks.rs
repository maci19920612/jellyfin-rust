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

async fn list_tasks(
    _auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<TaskInfoDto>>, ApiError> {
    state.sync_plugin_tasks().await;
    Ok(Json(state.tasks.list().await))
}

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
    state.run_scheduled_task(&task_id);
    Ok(StatusCode::NO_CONTENT)
}

/// Stops a running task. Only the trickplay task can be stopped; for the others this does
/// nothing.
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
