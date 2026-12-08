use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use http::StatusCode;
use jf_db::new_id;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::RwLock;

use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SyncPlayGroupDto {
    pub group_id: String,
    pub group_name: String,
    pub state: String,
    pub participants: Vec<String>,
    pub last_updated_at: String,
    pub position_ticks: i64,
    pub playlist: Vec<String>,
    pub playing_item_index: usize,
}

#[derive(Clone, Default)]
pub struct SyncPlayManager {
    groups: Arc<RwLock<HashMap<String, SyncPlayGroupDto>>>,
    user_group: Arc<RwLock<HashMap<String, String>>>,
    /// Member user ids per group id (internal; used to address WebSocket events).
    member_ids: Arc<RwLock<HashMap<String, Vec<String>>>>,
}

impl SyncPlayManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn list_groups(&self) -> Vec<SyncPlayGroupDto> {
        self.groups.read().await.values().cloned().collect()
    }

    pub async fn members(&self, group_id: &str) -> Vec<String> {
        self.member_ids
            .read()
            .await
            .get(group_id)
            .cloned()
            .unwrap_or_default()
    }

    pub async fn create_group(
        &self,
        user_id: &str,
        user_name: &str,
        group_name: Option<String>,
    ) -> SyncPlayGroupDto {
        let group_id = new_id();
        let group = SyncPlayGroupDto {
            group_id: group_id.clone(),
            group_name: group_name.unwrap_or_else(|| format!("{user_name}'s Group")),
            state: "Idle".to_string(),
            participants: vec![user_name.to_string()],
            last_updated_at: Utc::now().to_rfc3339(),
            position_ticks: 0,
            playlist: vec![],
            playing_item_index: 0,
        };
        self.groups.write().await.insert(group_id.clone(), group.clone());
        self.member_ids
            .write()
            .await
            .insert(group_id.clone(), vec![user_id.to_string()]);
        self.user_group
            .write()
            .await
            .insert(user_name.to_string(), group_id);
        group
    }

    pub async fn join_group(
        &self,
        user_id: &str,
        user_name: &str,
        group_id: &str,
    ) -> Option<SyncPlayGroupDto> {
        let mut groups = self.groups.write().await;
        let group = groups.get_mut(group_id)?;
        if !group.participants.iter().any(|p| p == user_name) {
            group.participants.push(user_name.to_string());
        }
        group.last_updated_at = Utc::now().to_rfc3339();
        let cloned = group.clone();
        let mut ids = self.member_ids.write().await;
        let members = ids.entry(group_id.to_string()).or_default();
        if !members.iter().any(|m| m == user_id) {
            members.push(user_id.to_string());
        }
        drop(ids);
        self.user_group
            .write()
            .await
            .insert(user_name.to_string(), group_id.to_string());
        Some(cloned)
    }

    pub async fn leave_group(&self, user_id: &str, user_name: &str) -> Option<String> {
        let group_id = self.user_group.write().await.remove(user_name)?;
        let mut groups = self.groups.write().await;
        if let Some(g) = groups.get_mut(&group_id) {
            g.participants.retain(|p| p != user_name);
            if g.participants.is_empty() {
                groups.remove(&group_id);
            }
        }
        let mut ids = self.member_ids.write().await;
        if let Some(members) = ids.get_mut(&group_id) {
            members.retain(|m| m != user_id);
            if members.is_empty() {
                ids.remove(&group_id);
            }
        }
        Some(group_id)
    }

    pub async fn update_user_group<F>(&self, user_name: &str, f: F) -> Option<SyncPlayGroupDto>
    where
        F: FnOnce(&mut SyncPlayGroupDto),
    {
        let group_id = self.user_group.read().await.get(user_name)?.clone();
        let mut groups = self.groups.write().await;
        let group = groups.get_mut(&group_id)?;
        f(group);
        group.last_updated_at = Utc::now().to_rfc3339();
        Some(group.clone())
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/SyncPlay/List", get(list_groups))
        .route("/SyncPlay/New", post(new_group))
        .route("/SyncPlay/Join", post(join_group))
        .route("/SyncPlay/Leave", post(leave_group))
        .route("/SyncPlay/Pause", post(pause_group))
        .route("/SyncPlay/Unpause", post(unpause_group))
        .route("/SyncPlay/Seek", post(seek_group))
        .route("/SyncPlay/SetNewQueue", post(set_queue))
        .route("/SyncPlay/Ping", post(ping_noop))
        .route("/SyncPlay/Ready", post(ping_noop))
}

/// Sends a SyncPlay event to the group's current members plus `extra` user ids (such as the
/// user who just left).
async fn notify_group(
    state: &AppState,
    group_id: &str,
    extra: &[String],
    message_type: &str,
    data: Option<serde_json::Value>,
) {
    let mut recipients = state.syncplay.members(group_id).await;
    recipients.extend(extra.iter().cloned());
    state.ws_hub.send_to_users(&recipients, message_type, data);
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct NewGroupBody {
    #[serde(alias = "groupName")]
    group_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JoinGroupBody {
    #[serde(alias = "groupId")]
    group_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SeekBody {
    #[serde(alias = "positionTicks")]
    position_ticks: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SetQueueBody {
    #[serde(default, alias = "playingQueue")]
    playing_queue: Vec<String>,
    #[serde(default, alias = "playingItemPosition")]
    playing_item_position: usize,
    #[serde(default, alias = "startPositionTicks")]
    start_position_ticks: i64,
}

async fn list_groups(_auth: AuthUser, State(state): State<AppState>) -> Json<Vec<SyncPlayGroupDto>> {
    Json(state.syncplay.list_groups().await)
}

async fn new_group(
    auth: AuthUser,
    State(state): State<AppState>,
    body: Option<Json<NewGroupBody>>,
) -> Json<SyncPlayGroupDto> {
    let name = body.and_then(|b| b.0.group_name);
    let group = state.syncplay.create_group(&auth.user.id, &auth.user.name, name).await;
    notify_group(
        &state,
        &group.group_id,
        &[],
        "SyncPlayGroupUpdate",
        Some(json!({ "GroupId": group.group_id, "Type": "GroupJoined", "Data": group })),
    ).await;
    Json(group)
}

async fn join_group(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<JoinGroupBody>,
) -> Result<StatusCode, ApiError> {
    let group = state
        .syncplay
        .join_group(&auth.user.id, &auth.user.name, &body.group_id)
        .await
        .ok_or_else(|| ApiError::NotFound("SyncPlay group not found".to_string()))?;
    notify_group(
        &state,
        &group.group_id,
        &[],
        "SyncPlayGroupUpdate",
        Some(json!({ "GroupId": group.group_id, "Type": "UserJoined", "Data": auth.user.name })),
    ).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn leave_group(auth: AuthUser, State(state): State<AppState>) -> StatusCode {
    if let Some(gid) = state.syncplay.leave_group(&auth.user.id, &auth.user.name).await {
        notify_group(
            &state,
            &gid,
            std::slice::from_ref(&auth.user.id),
            "SyncPlayGroupUpdate",
            Some(json!({ "GroupId": gid, "Type": "UserLeft", "Data": auth.user.name })),
        ).await;
    }
    StatusCode::NO_CONTENT
}

async fn pause_group(auth: AuthUser, State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    let group = state
        .syncplay
        .update_user_group(&auth.user.name, |g| g.state = "Paused".to_string())
        .await
        .ok_or_else(|| ApiError::NotFound("User is not in a SyncPlay group".to_string()))?;
    notify_group(
        &state,
        &group.group_id,
        &[],
        "SyncPlayCommand",
        Some(json!({ "GroupId": group.group_id, "Command": "Pause", "PositionTicks": group.position_ticks, "When": Utc::now().to_rfc3339() })),
    ).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn unpause_group(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    let group = state
        .syncplay
        .update_user_group(&auth.user.name, |g| g.state = "Playing".to_string())
        .await
        .ok_or_else(|| ApiError::NotFound("User is not in a SyncPlay group".to_string()))?;
    notify_group(
        &state,
        &group.group_id,
        &[],
        "SyncPlayCommand",
        Some(json!({ "GroupId": group.group_id, "Command": "Unpause", "PositionTicks": group.position_ticks, "When": Utc::now().to_rfc3339() })),
    ).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn seek_group(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<SeekBody>,
) -> Result<StatusCode, ApiError> {
    let group = state
        .syncplay
        .update_user_group(&auth.user.name, |g| g.position_ticks = body.position_ticks)
        .await
        .ok_or_else(|| ApiError::NotFound("User is not in a SyncPlay group".to_string()))?;
    notify_group(
        &state,
        &group.group_id,
        &[],
        "SyncPlayCommand",
        Some(json!({ "GroupId": group.group_id, "Command": "Seek", "PositionTicks": body.position_ticks, "When": Utc::now().to_rfc3339() })),
    ).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_queue(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<SetQueueBody>,
) -> Result<StatusCode, ApiError> {
    let group = state
        .syncplay
        .update_user_group(&auth.user.name, |g| {
            g.playlist = body.playing_queue;
            g.playing_item_index = body.playing_item_position;
            g.position_ticks = body.start_position_ticks;
            g.state = "Playing".to_string();
        })
        .await
        .ok_or_else(|| ApiError::NotFound("User is not in a SyncPlay group".to_string()))?;
    notify_group(
        &state,
        &group.group_id,
        &[],
        "SyncPlayGroupUpdate",
        Some(json!({ "GroupId": group.group_id, "Type": "PlayQueue", "Data": group })),
    ).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn ping_noop(_auth: AuthUser) -> StatusCode {
    StatusCode::NO_CONTENT
}
