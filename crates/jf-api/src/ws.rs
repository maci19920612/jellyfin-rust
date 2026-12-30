use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, Utc};
use futures::{SinkExt, StreamExt};
use jf_db::new_id;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, warn};

use crate::extractors::AuthUser;
use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WsOutboundMessage {
    pub message_type: String,
    pub message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WsInboundMessage {
    #[serde(alias = "messageType")]
    message_type: String,
}

/// Who may receive a message. Targets are user ids.
#[derive(Debug, Clone)]
pub enum Audience {
    All,
    User(String),
    Users(Vec<String>),
}

impl Audience {
    fn includes(&self, user_id: &str) -> bool {
        match self {
            Audience::All => true,
            Audience::User(u) => u == user_id,
            Audience::Users(us) => us.iter().any(|u| u == user_id),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HubEvent {
    audience: Audience,
    message: WsOutboundMessage,
}

/// How often a client must be heard from, in seconds, as it is told in `ForceKeepAlive`.
const KEEP_ALIVE_SECS: u64 = 60;

/// A socket that wasn't heard from for this long is closed: its device is gone, or lost its
/// network without a word.
const SILENCE_LIMIT: Duration = Duration::from_secs(KEEP_ALIVE_SECS * 3 / 2);

/// How long it is remembered when a session's last socket closed: longer than any session is taken
/// to play without a report.
const LEFT_KEPT_FOR: chrono::Duration = chrono::Duration::hours(1);

/// The connected sockets by session, for messages that are for one session only.
#[derive(Default)]
struct SessionSockets {
    next_socket: u64,
    by_session: HashMap<String, Vec<SessionSocket>>,
    /// When the last socket of a session without one closed.
    left_at: HashMap<String, DateTime<Utc>>,
}

struct SessionSocket {
    id: u64,
    tx: mpsc::Sender<WsOutboundMessage>,
    since: Instant,
    /// When the client last sent anything.
    heard: Instant,
}

impl SessionSockets {
    fn note_left(&mut self, session_id: &str, at: DateTime<Utc>) {
        let oldest = Utc::now() - LEFT_KEPT_FOR;
        self.left_at.retain(|_, left| *left > oldest);
        self.left_at.insert(session_id.to_string(), at);
    }
}

/// Takes the socket off the hub when it is dropped.
struct SocketRegistration {
    hub: WsHub,
    session_id: String,
    socket: u64,
}

impl SocketRegistration {
    fn heard(&self) {
        let mut sessions = self.hub.sessions();
        let sockets = sessions.by_session.get_mut(&self.session_id).into_iter().flatten();
        for socket in sockets.filter(|s| s.id == self.socket) {
            socket.heard = Instant::now();
        }
    }
}

impl Drop for SocketRegistration {
    fn drop(&mut self) {
        let mut sessions = self.hub.sessions();
        let Some(sockets) = sessions.by_session.get_mut(&self.session_id) else {
            return;
        };
        let silent = sockets.iter().find(|s| s.id == self.socket).map(|s| s.heard.elapsed());
        sockets.retain(|s| s.id != self.socket);
        if sockets.is_empty() {
            sessions.by_session.remove(&self.session_id);
            // One that was closed for its silence was gone when it was last heard from.
            let silent = silent.filter(|s| *s >= SILENCE_LIMIT).unwrap_or_default();
            sessions.note_left(&self.session_id, Utc::now() - silent);
        }
    }
}

#[derive(Clone)]
pub struct WsHub {
    tx: broadcast::Sender<HubEvent>,
    started_at: DateTime<Utc>,
    sessions: Arc<Mutex<SessionSockets>>,
}

impl Default for WsHub {
    fn default() -> Self {
        Self::new()
    }
}

impl WsHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self { tx, started_at: Utc::now(), sessions: Arc::default() }
    }

    fn sessions(&self) -> MutexGuard<'_, SessionSockets> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a socket of `session_id`, which gets the session's messages through `tx`.
    fn register(&self, session_id: &str, tx: mpsc::Sender<WsOutboundMessage>) -> SocketRegistration {
        let mut sessions = self.sessions();
        sessions.next_socket += 1;
        let socket = sessions.next_socket;
        sessions.left_at.remove(session_id);
        sessions.by_session.entry(session_id.to_string()).or_default().push(SessionSocket {
            id: socket,
            tx,
            since: Instant::now(),
            heard: Instant::now(),
        });
        SocketRegistration { hub: self.clone(), session_id: session_id.to_string(), socket }
    }

    /// Whether the session has a socket open, so that it gets playback commands.
    pub fn is_connected(&self, session_id: &str) -> bool {
        self.sessions().by_session.contains_key(session_id)
    }

    /// When the session's last socket closed; none while it has one, and if it had none lately.
    /// One that `uses_socket`s and has had none since the server started lost its last one by then.
    pub fn left_at(&self, session_id: &str, uses_socket: bool) -> Option<DateTime<Utc>> {
        let sessions = self.sessions();
        if sessions.by_session.contains_key(session_id) {
            return None;
        }
        sessions.left_at.get(session_id).copied().or(uses_socket.then_some(self.started_at))
    }

    /// Notes that the last socket of the session closed at `at`. The hub does so itself; this is
    /// for tests that can't wait.
    pub fn note_left(&self, session_id: &str, at: DateTime<Utc>) {
        self.sessions().note_left(session_id, at);
    }

    /// How long a client has surely had something it was sent `ago`: from then, or from its
    /// connection if that is later, until it was last heard from on the same socket. A socket whose
    /// network is away counts only until it went.
    pub fn received_for(&self, session_id: &str, ago: Duration) -> Duration {
        let now = Instant::now();
        let sent = now.checked_sub(ago).unwrap_or(now);
        let sessions = self.sessions();
        let sockets = sessions.by_session.get(session_id).into_iter().flatten();
        sockets
            .map(|s| s.heard.saturating_duration_since(s.since.max(sent)))
            .max()
            .unwrap_or_default()
    }

    /// Asks the player of one session for something, as upstream's `Playstate` message. A session
    /// without a socket doesn't get it.
    pub fn send_playstate(&self, session_id: &str, data: Value) {
        let message = playstate_message(data);
        for socket in self.sessions().by_session.get(session_id).into_iter().flatten() {
            // Its queue is full (the client doesn't read), or the connection is just ending.
            if socket.tx.try_send(message.clone()).is_err() {
                warn!("a websocket took no playstate command; dropped");
            }
        }
    }

    fn publish(&self, audience: Audience, message_type: impl Into<String>, data: Option<Value>) {
        let message = WsOutboundMessage {
            message_type: message_type.into(),
            message_id: new_id(),
            data,
        };
        let _ = self.tx.send(HubEvent { audience, message });
    }

    /// Sends to every connected client.
    pub fn broadcast(&self, message_type: impl Into<String>, data: Option<Value>) {
        self.publish(Audience::All, message_type, data);
    }

    /// Sends only to the sockets of the given user ids.
    pub fn send_to_users(
        &self,
        user_ids: &[String],
        message_type: impl Into<String>,
        data: Option<Value>,
    ) {
        self.publish(Audience::Users(user_ids.to_vec()), message_type, data);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.tx.subscribe()
    }
}

fn playstate_message(data: Value) -> WsOutboundMessage {
    WsOutboundMessage {
        message_type: "Playstate".to_string(),
        message_id: new_id(),
        data: Some(data),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/socket", get(ws_handler))
        .route("/embywebsocket", get(ws_handler))
}

#[utoipa::path(
    get,
    path = "/socket",
    tag = "WebSocket",
    summary = "Open the WebSocket",
    responses(
        (status = 101, description = "Switched to the WebSocket protocol"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
async fn ws_handler(
    ws: WebSocketUpgrade,
    auth: AuthUser,
    State(state): State<AppState>,
) -> Response {
    let user_id = auth.user.id.clone();
    let user_name = auth.user.name.clone();
    let session_id = auth.session.id;
    ws.on_upgrade(move |socket| handle_socket(socket, state, user_id, user_name, session_id))
}

#[utoipa::path(
    get,
    path = "/embywebsocket",
    tag = "WebSocket",
    summary = "Open the WebSocket (Emby path)",
    description = "Same as `GET /socket`.",
    responses(
        (status = 101, description = "Switched to the WebSocket protocol"),
        (status = 401, description = "Not signed in"),
    ),
    security(("token" = [])),
)]
#[allow(dead_code)]
fn ws_handler_doc_alias_1() {}


/// Forwards hub events addressed to `user_id`, plus direct messages (replies, and commands for the
/// socket's session), to `sink`. A client that
/// falls behind the broadcast channel misses the skipped messages but keeps receiving.
pub async fn pump_messages<S>(
    mut sink: S,
    mut rx: broadcast::Receiver<HubEvent>,
    mut direct: mpsc::Receiver<WsOutboundMessage>,
    user_id: String,
) where
    S: futures::Sink<Message> + Unpin,
{
    loop {
        let msg = tokio::select! {
            event = rx.recv() => match event {
                Ok(event) if event.audience.includes(&user_id) => event.message,
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(skipped, "websocket client lagged; messages dropped");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            reply = direct.recv() => match reply {
                Some(msg) => msg,
                None => break,
            },
        };
        match serde_json::to_string(&msg) {
            Ok(text) => {
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
            Err(err) => warn!(error = %err, "failed to serialize websocket message"),
        }
    }
}

async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    user_id: String,
    user_name: String,
    session_id: String,
) {
    debug!(user = %user_name, "websocket connected");
    let (mut sender, mut receiver) = socket.split();
    let rx = state.ws_hub.subscribe();
    let (direct_tx, direct_rx) = mpsc::channel(16);

    let hello = WsOutboundMessage {
        message_type: "ForceKeepAlive".to_string(),
        message_id: new_id(),
        data: Some(json!(KEEP_ALIVE_SECS)),
    };
    if let Ok(text) = serde_json::to_string(&hello) {
        let _ = sender.send(Message::Text(text.into())).await;
    }

    let registration = state.ws_hub.register(&session_id, direct_tx.clone());
    if let Err(err) = state.db.mark_session_uses_socket(&session_id).await {
        warn!(error = %err, "couldn't note the session's websocket");
    }
    // A stop that the session hasn't answered may have been lost with its last connection. Looked
    // up after the registration, so that one asked for meanwhile comes one way or the other.
    if let Ok(Some(session)) = state.db.get_session_by_id(&session_id).await
        && session.stop_requested_at.is_some()
    {
        let _ = direct_tx.try_send(playstate_message(json!({ "Command": "Stop" })));
    }
    let send_task = tokio::spawn(pump_messages(sender, rx, direct_rx, user_id));

    while let Ok(Some(Ok(frame))) = tokio::time::timeout(SILENCE_LIMIT, receiver.next()).await {
        registration.heard();
        match frame {
            Message::Text(text) => {
                if let Ok(inbound) = serde_json::from_str::<WsInboundMessage>(&text)
                    && inbound.message_type == "KeepAlive"
                {
                    let reply = WsOutboundMessage {
                        message_type: "KeepAlive".to_string(),
                        message_id: new_id(),
                        data: None,
                    };
                    // A full queue means the client is flooding; drop the reply.
                    let _ = direct_tx.try_send(reply);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    send_task.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_socket_has_received_nothing_since() {
        let hub = WsHub::new();
        let ago = |s| Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
        assert_eq!(hub.received_for("s1", Duration::from_secs(40)), Duration::ZERO);
        let (tx, _rx) = mpsc::channel(4);
        let socket = hub.register("s1", tx);
        // Connected ten minutes ago and last heard from before the command was sent.
        let set = |since, heard| {
            let mut sessions = hub.sessions();
            let s = &mut sessions.by_session.get_mut("s1").unwrap()[0];
            (s.since, s.heard) = (since, heard);
        };
        set(ago(600), ago(45));
        assert_eq!(hub.received_for("s1", Duration::from_secs(40)), Duration::ZERO);
        socket.heard();
        let had = hub.received_for("s1", Duration::from_secs(40));
        assert!((39..=41).contains(&had.as_secs()), "{had:?}");
        // Sent long ago, but the client is only just back.
        set(ago(2), ago(0));
        assert!(hub.received_for("s1", Duration::from_secs(600)).as_secs() <= 3);
    }

    #[test]
    fn a_closed_socket_is_forgotten() {
        let hub = WsHub::new();
        let (first_tx, mut first_rx) = mpsc::channel(4);
        let (second_tx, mut second_rx) = mpsc::channel(4);
        let first = hub.register("s1", first_tx);
        let second = hub.register("s1", second_tx);
        drop(first);
        assert!(hub.is_connected("s1"));
        hub.send_playstate("s1", json!({ "Command": "Pause" }));
        assert!(first_rx.try_recv().is_err());
        assert_eq!(second_rx.try_recv().unwrap().message_type, "Playstate");
        assert!(hub.left_at("s1", true).is_none(), "one is left");
        drop(second);
        assert!(!hub.is_connected("s1"));
        assert!(hub.sessions().by_session.is_empty());
        assert!(Utc::now() - hub.left_at("s1", true).unwrap() < chrono::Duration::seconds(5));
        let (tx, _rx) = mpsc::channel(4);
        let _third = hub.register("s1", tx);
        assert!(hub.left_at("s1", true).is_none(), "it is back");
    }

    #[test]
    fn a_restarted_server_waits_for_the_sockets_there_were() {
        let hub = WsHub::new();
        assert_eq!(hub.left_at("s1", true), Some(hub.started_at));
        assert_eq!(hub.left_at("s1", false), None, "it never had one");
        let (tx, _rx) = mpsc::channel(4);
        let _socket = hub.register("s1", tx);
        assert_eq!(hub.left_at("s1", true), None);
    }

    #[test]
    fn a_socket_closed_for_its_silence_left_when_it_was_last_heard_from() {
        let hub = WsHub::new();
        let (tx, _rx) = mpsc::channel(4);
        let socket = hub.register("s1", tx);
        let heard = Instant::now().checked_sub(SILENCE_LIMIT + Duration::from_secs(5)).unwrap();
        hub.sessions().by_session.get_mut("s1").unwrap()[0].heard = heard;
        drop(socket);
        let ago = Utc::now() - hub.left_at("s1", true).unwrap();
        assert!((94..=96).contains(&ago.num_seconds()), "{ago:?}");
    }
}
