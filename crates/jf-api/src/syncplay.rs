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
#[derive(utoipa::ToSchema)]
pub struct SyncPlayGroupDto {
    pub group_id: String,
    pub group_name: String,
    pub state: String,
    pub participants: Vec<String>,
    #[serde(default)]
    pub participant_count: usize,
    pub last_updated_at: String,
    pub position_ticks: i64,
    pub playlist: Vec<String>,
    pub playing_item_index: usize,
}

/// Upper bound on concurrently existing groups.
pub const MAX_GROUPS: usize = 100;

#[derive(Clone, Default)]
pub struct SyncPlayManager {
    groups: Arc<RwLock<HashMap<String, SyncPlayGroupDto>>>,
    /// Member user ids per group id (internal; used to address WebSocket events).
    /// Lock order: `groups`, then `member_ids`.
    member_ids: Arc<RwLock<HashMap<String, Vec<String>>>>,
}

/// Result of creating or joining a group.
pub struct GroupChange {
    pub group: SyncPlayGroupDto,
    /// The group the user was removed from, if any (it may no longer exist).
    pub left: Option<String>,
    /// False when the user was already a member (nothing changed).
    pub changed: bool,
}

/// Removes the user from their current group; deletes the group when it becomes empty.
fn leave_locked(
    groups: &mut HashMap<String, SyncPlayGroupDto>,
    ids: &mut HashMap<String, Vec<String>>,
    user_id: &str,
    user_name: &str,
) -> Option<String> {
    let gid = ids
        .iter()
        .find(|(_, m)| m.iter().any(|m| m == user_id))
        .map(|(g, _)| g.clone())?;
    let members = ids.get_mut(&gid)?;
    members.retain(|m| m != user_id);
    let empty = members.is_empty();
    if empty {
        ids.remove(&gid);
    }
    if let Some(g) = groups.get_mut(&gid) {
        g.participants.retain(|p| p != user_name);
        g.participant_count = g.participants.len();
        if empty || g.participants.is_empty() {
            groups.remove(&gid);
        }
    }
    Some(gid)
}

impl SyncPlayManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lists groups. Only members see a group's participant names; everyone sees the count.
    pub async fn list_groups(&self, viewer: &str) -> Vec<SyncPlayGroupDto> {
        let groups = self.groups.read().await;
        let ids = self.member_ids.read().await;
        groups
            .values()
            .map(|g| {
                let mut g = g.clone();
                let member = ids
                    .get(&g.group_id)
                    .is_some_and(|m| m.iter().any(|m| m == viewer));
                if !member {
                    g.participants.clear();
                }
                g
            })
            .collect()
    }

    pub async fn members(&self, group_id: &str) -> Vec<String> {
        self.member_ids
            .read()
            .await
            .get(group_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Creates a group, first leaving the user's current one. Fails with 503 at the cap.
    pub async fn create_group(
        &self,
        user_id: &str,
        user_name: &str,
        group_name: Option<String>,
    ) -> Result<GroupChange, ApiError> {
        let mut groups = self.groups.write().await;
        let mut ids = self.member_ids.write().await;
        let frees_one = ids
            .values()
            .any(|m| m.len() == 1 && m[0] == user_id);
        if groups.len() - usize::from(frees_one) >= MAX_GROUPS {
            return Err(ApiError::ServiceUnavailable(
                "Too many SyncPlay groups".to_string(),
            ));
        }
        let left = leave_locked(&mut groups, &mut ids, user_id, user_name);
        let group_id = new_id();
        let group = SyncPlayGroupDto {
            group_id: group_id.clone(),
            group_name: group_name.unwrap_or_else(|| format!("{user_name}'s Group")),
            state: "Idle".to_string(),
            participants: vec![user_name.to_string()],
            participant_count: 1,
            last_updated_at: Utc::now().to_rfc3339(),
            position_ticks: 0,
            playlist: vec![],
            playing_item_index: 0,
        };
        groups.insert(group_id.clone(), group.clone());
        ids.insert(group_id, vec![user_id.to_string()]);
        Ok(GroupChange { group, left, changed: true })
    }

    /// Joins a group, first leaving the user's current one. `None` if the group is unknown.
    pub async fn join_group(
        &self,
        user_id: &str,
        user_name: &str,
        group_id: &str,
    ) -> Option<GroupChange> {
        let mut groups = self.groups.write().await;
        let mut ids = self.member_ids.write().await;
        let target = groups.get(group_id)?;
        if ids
            .get(group_id)
            .is_some_and(|m| m.iter().any(|m| m == user_id))
        {
            return Some(GroupChange { group: target.clone(), left: None, changed: false });
        }
        let left = leave_locked(&mut groups, &mut ids, user_id, user_name);
        // The group we just left may have been the target only if the user was a member,
        // which was handled above, so the target still exists.
        let group = groups.get_mut(group_id)?;
        group.participants.push(user_name.to_string());
        group.participant_count = group.participants.len();
        group.last_updated_at = Utc::now().to_rfc3339();
        let group = group.clone();
        ids.entry(group_id.to_string())
            .or_default()
            .push(user_id.to_string());
        Some(GroupChange { group, left, changed: true })
    }

    pub async fn leave_group(&self, user_id: &str, user_name: &str) -> Option<String> {
        let mut groups = self.groups.write().await;
        let mut ids = self.member_ids.write().await;
        leave_locked(&mut groups, &mut ids, user_id, user_name)
    }

    /// Applies `f` to the group the user belongs to; `None` if they are in no group.
    pub async fn update_user_group<F>(&self, user_id: &str, f: F) -> Option<SyncPlayGroupDto>
    where
        F: FnOnce(&mut SyncPlayGroupDto),
    {
        let mut groups = self.groups.write().await;
        let ids = self.member_ids.read().await;
        let group_id = ids
            .iter()
            .find(|(_, m)| m.iter().any(|m| m == user_id))
            .map(|(g, _)| g.clone())?;
        drop(ids);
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
#[derive(utoipa::ToSchema)]
struct NewGroupBody {
    #[serde(alias = "groupName")]
    group_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct JoinGroupBody {
    #[serde(alias = "groupId")]
    group_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct SeekBody {
    #[serde(alias = "positionTicks")]
    position_ticks: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
struct SetQueueBody {
    #[serde(default, alias = "playingQueue")]
    playing_queue: Vec<String>,
    #[serde(default, alias = "playingItemPosition")]
    playing_item_position: usize,
    #[serde(default, alias = "startPositionTicks")]
    start_position_ticks: i64,
}

#[utoipa::path(
    get,
    path = "/SyncPlay/List",
    tag = "SyncPlay",
    summary = "List SyncPlay groups",
    responses(
        (status = 200, description = "Success", body = Vec<SyncPlayGroupDto>),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn list_groups(auth: AuthUser, State(state): State<AppState>) -> Json<Vec<SyncPlayGroupDto>> {
    Json(state.syncplay.list_groups(&auth.user.id).await)
}

#[utoipa::path(
    post,
    path = "/SyncPlay/New",
    tag = "SyncPlay",
    summary = "Create a SyncPlay group",
    request_body = NewGroupBody,
    responses(
        (status = 200, description = "Success", body = SyncPlayGroupDto),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn new_group(
    auth: AuthUser,
    State(state): State<AppState>,
    body: Option<Json<NewGroupBody>>,
) -> Result<Json<SyncPlayGroupDto>, ApiError> {
    let name = body.and_then(|b| b.0.group_name);
    let change = state
        .syncplay
        .create_group(&auth.user.id, &auth.user.name, name)
        .await?;
    notify_left(&state, &auth, change.left.as_deref()).await;
    let group = change.group;
    notify_group(
        &state,
        &group.group_id,
        &[],
        "SyncPlayGroupUpdate",
        Some(json!({ "GroupId": group.group_id, "Type": "GroupJoined", "Data": group })),
    ).await;
    Ok(Json(group))
}

/// Tells the remaining members of the group the user just left (if any) that they left.
async fn notify_left(state: &AppState, auth: &AuthUser, left: Option<&str>) {
    if let Some(gid) = left {
        notify_group(
            state,
            gid,
            &[],
            "SyncPlayGroupUpdate",
            Some(json!({ "GroupId": gid, "Type": "UserLeft", "Data": auth.user.name })),
        ).await;
    }
}

#[utoipa::path(
    post,
    path = "/SyncPlay/Join",
    tag = "SyncPlay",
    summary = "Join a SyncPlay group",
    request_body = JoinGroupBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn join_group(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<JoinGroupBody>,
) -> Result<StatusCode, ApiError> {
    let change = state
        .syncplay
        .join_group(&auth.user.id, &auth.user.name, &body.group_id)
        .await
        .ok_or_else(|| ApiError::NotFound("SyncPlay group not found".to_string()))?;
    if !change.changed {
        return Ok(StatusCode::NO_CONTENT);
    }
    notify_left(&state, &auth, change.left.as_deref()).await;
    let group = change.group;
    notify_group(
        &state,
        &group.group_id,
        &[],
        "SyncPlayGroupUpdate",
        Some(json!({ "GroupId": group.group_id, "Type": "UserJoined", "Data": auth.user.name })),
    ).await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/SyncPlay/Leave",
    tag = "SyncPlay",
    summary = "Leave the SyncPlay group",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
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

#[utoipa::path(
    post,
    path = "/SyncPlay/Pause",
    tag = "SyncPlay",
    summary = "Pause the SyncPlay group",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn pause_group(auth: AuthUser, State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    let group = state
        .syncplay
        .update_user_group(&auth.user.id, |g| g.state = "Paused".to_string())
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

#[utoipa::path(
    post,
    path = "/SyncPlay/Unpause",
    tag = "SyncPlay",
    summary = "Resume the SyncPlay group",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn unpause_group(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    let group = state
        .syncplay
        .update_user_group(&auth.user.id, |g| g.state = "Playing".to_string())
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

#[utoipa::path(
    post,
    path = "/SyncPlay/Seek",
    tag = "SyncPlay",
    summary = "Seek the SyncPlay group",
    request_body = SeekBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn seek_group(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<SeekBody>,
) -> Result<StatusCode, ApiError> {
    let group = state
        .syncplay
        .update_user_group(&auth.user.id, |g| g.position_ticks = body.position_ticks)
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

#[utoipa::path(
    post,
    path = "/SyncPlay/SetNewQueue",
    tag = "SyncPlay",
    summary = "Set the SyncPlay queue",
    request_body = SetQueueBody,
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = [])),
)]
async fn set_queue(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<SetQueueBody>,
) -> Result<StatusCode, ApiError> {
    let group = state
        .syncplay
        .update_user_group(&auth.user.id, |g| {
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

#[utoipa::path(
    post,
    path = "/SyncPlay/Ping",
    tag = "SyncPlay",
    summary = "SyncPlay ping (ignored)",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn ping_noop(_auth: AuthUser) -> StatusCode {
    StatusCode::NO_CONTENT
}

#[utoipa::path(
    post,
    path = "/SyncPlay/Ready",
    tag = "SyncPlay",
    summary = "SyncPlay ready (ignored)",
    description = "Same as `POST /SyncPlay/Ping`.",
    responses(
        (status = 204, description = "Success"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
#[allow(dead_code)]
fn ping_noop_doc_alias_1() {}


#[cfg(test)]
mod tests {
    use super::*;

    async fn create(m: &SyncPlayManager, user: &str) -> Result<GroupChange, ApiError> {
        m.create_group(user, user, None).await
    }

    #[tokio::test]
    async fn repeated_new_group_keeps_one() {
        let m = SyncPlayManager::new();
        for _ in 0..10 {
            create(&m, "u1").await.unwrap();
        }
        assert_eq!(m.list_groups("u1").await.len(), 1);
    }

    #[tokio::test]
    async fn group_cap_enforced() {
        let m = SyncPlayManager::new();
        for i in 0..MAX_GROUPS {
            create(&m, &format!("u{i}")).await.unwrap();
        }
        assert!(matches!(
            create(&m, "extra").await,
            Err(ApiError::ServiceUnavailable(_))
        ));
        // Re-creating one's own group at the cap succeeds.
        create(&m, "u0").await.unwrap();
        assert_eq!(m.list_groups("u0").await.len(), MAX_GROUPS);
    }

    #[tokio::test]
    async fn cap_failure_leaves_user_in_group() {
        let m = SyncPlayManager::new();
        let first = create(&m, "u0").await.unwrap().group;
        m.join_group("guest", "guest", &first.group_id).await.unwrap();
        for i in 1..MAX_GROUPS {
            create(&m, &format!("u{i}")).await.unwrap();
        }
        assert!(create(&m, "guest").await.is_err());
        assert_eq!(m.members(&first.group_id).await.len(), 2);
    }

    #[tokio::test]
    async fn non_member_cannot_see_participants() {
        let m = SyncPlayManager::new();
        create(&m, "alice").await.unwrap();
        let seen = m.list_groups("bob").await;
        assert!(seen[0].participants.is_empty());
        assert_eq!(seen[0].participant_count, 1);
        assert_eq!(m.list_groups("alice").await[0].participants, vec!["alice"]);
    }

    #[tokio::test]
    async fn non_member_cannot_control() {
        let m = SyncPlayManager::new();
        create(&m, "alice").await.unwrap();
        assert!(m.update_user_group("bob", |g| g.state = "Paused".into()).await.is_none());
    }

    #[tokio::test]
    async fn join_leaves_previous_group_and_frees_empty_one() {
        let m = SyncPlayManager::new();
        let a = create(&m, "alice").await.unwrap().group;
        let b = create(&m, "bob").await.unwrap().group;
        let change = m.join_group("alice", "alice", &b.group_id).await.unwrap();
        assert_eq!(change.left.as_deref(), Some(a.group_id.as_str()));
        let groups = m.list_groups("alice").await;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].participant_count, 2);
        // Joining the current group again is a no-op.
        let again = m.join_group("alice", "alice", &b.group_id).await.unwrap();
        assert!(!again.changed && again.left.is_none());
        assert_eq!(m.members(&b.group_id).await.len(), 2);
    }
}
