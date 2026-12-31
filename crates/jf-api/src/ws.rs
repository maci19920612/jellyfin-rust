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
use jf_db::{new_id, SessionRow, UserRow};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::sleep_until;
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
    /// The session that a `Sessions` message goes to, which is one of those it lists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_session_id: Option<String>,
}

impl WsOutboundMessage {
    fn new(message_type: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            message_type: message_type.into(),
            message_id: new_id(),
            data,
            own_session_id: None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WsInboundMessage {
    #[serde(alias = "messageType")]
    message_type: String,
    #[serde(default, alias = "data")]
    data: Value,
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

/// How long a new socket has to say with `SessionsStart` that it only watches the sessions, and one
/// that said `SessionsStop` to close: after that it is a player's.
const DECIDES_WITHIN: Duration = Duration::from_secs(5);

/// A stop that a session hasn't answered goes to a new socket after this, unless it turns out to
/// watch by then: long enough for its first message, short for a player that plays on.
const HELD_STOP_AFTER: Duration = Duration::from_secs(1);

/// The connected sockets by session, for messages that are for one session only.
#[derive(Default)]
struct SessionSockets {
    next_socket: u64,
    by_session: HashMap<String, Vec<SessionSocket>>,
    /// When the last player's socket of a session without one closed.
    left_at: HashMap<String, DateTime<Utc>>,
}

struct SessionSocket {
    id: u64,
    tx: mpsc::Sender<WsOutboundMessage>,
    since: Instant,
    /// When the client last sent anything.
    heard: Instant,
    role: Role,
}

/// What a socket is for. Only a player's says anything about the session's playback: whether it is
/// still there, and whether it takes commands. A session can have both kinds, as when a player and
/// a home page are open in two tabs of a browser.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    /// Just opened. It counts as a player's, unless it turns out to watch.
    New(Instant),
    /// It sent `SessionsStart` before anything made it a player's: it shows the sessions.
    Watches,
    /// It watched until it sent `SessionsStop`. It is about to close, or to be a player's.
    Watched(Instant),
    /// A player's. It stays one, also if it subscribes to the sessions later.
    Player,
}

impl Role {
    fn is_players(self) -> bool {
        matches!(self, Role::New(_) | Role::Player)
    }
}

impl SessionSockets {
    fn has_players(&self, session_id: &str) -> bool {
        self.by_session.get(session_id).into_iter().flatten().any(|s| s.role.is_players())
    }

    fn note_left(&mut self, session_id: &str, at: DateTime<Utc>) {
        let oldest = Utc::now() - LEFT_KEPT_FOR;
        self.left_at.retain(|_, left| *left > oldest);
        self.left_at.insert(session_id.to_string(), at);
    }
}

/// Takes the socket off the hub when it is dropped.
struct SocketRegistration {
    hub: WsHub,
    user_id: String,
    session_id: String,
    socket: u64,
}

impl SocketRegistration {
    fn update<T>(&self, change: impl FnOnce(&mut SessionSocket) -> T) -> Option<T> {
        let mut sessions = self.hub.sessions();
        let sockets = sessions.by_session.get_mut(&self.session_id)?;
        sockets.iter_mut().find(|s| s.id == self.socket).map(change)
    }

    fn heard(&self) {
        self.update(|s| s.heard = Instant::now());
    }

    fn role(&self) -> Option<Role> {
        self.update(|s| s.role)
    }

    /// When the socket becomes a player's, if it isn't one yet and says nothing more.
    fn decides_at(&self) -> Option<Instant> {
        match self.role()? {
            Role::New(since) | Role::Watched(since) => Some(since + DECIDES_WITHIN),
            Role::Watches | Role::Player => None,
        }
    }

    /// The client subscribed to the sessions.
    fn watches(&self) {
        let was = self.update(|s| {
            let was = s.role;
            if was != Role::Player {
                s.role = Role::Watches;
            }
            was
        });
        if matches!(was, Some(Role::New(_))) {
            self.hub.sessions_changed(&self.user_id);
        }
    }

    /// The client ended its subscription.
    fn watched(&self) {
        self.update(|s| {
            if s.role == Role::Watches {
                s.role = Role::Watched(Instant::now());
            }
        });
    }

    fn is_players(&self) {
        self.update(|s| s.role = Role::Player);
        self.hub.sessions().left_at.remove(&self.session_id);
        self.hub.sessions_changed(&self.user_id);
    }
}

impl Drop for SocketRegistration {
    fn drop(&mut self) {
        let mut sessions = self.hub.sessions();
        let Some(sockets) = sessions.by_session.get_mut(&self.session_id) else {
            return;
        };
        let Some(at) = sockets.iter().position(|s| s.id == self.socket) else {
            return;
        };
        let socket = sockets.remove(at);
        if sockets.is_empty() {
            sessions.by_session.remove(&self.session_id);
        }
        if !socket.role.is_players() || sessions.has_players(&self.session_id) {
            return;
        }
        // One that was closed for its silence was gone when it was last heard from.
        let silent = Some(socket.heard.elapsed()).filter(|s| *s >= SILENCE_LIMIT).unwrap_or_default();
        sessions.note_left(&self.session_id, Utc::now() - silent);
        drop(sessions);
        self.hub.sessions_changed(&self.user_id);
    }
}

/// Counts the changes to the list of sessions, so that who watches it knows when to look again.
#[derive(Default)]
struct SessionChanges {
    /// Every change, for admins, who see every session.
    all: u64,
    /// The changes to sessions of more than one user.
    shared: u64,
    by_user: HashMap<String, u64>,
}

impl SessionChanges {
    /// Grows with every change to the sessions that the user sees.
    fn version_for(&self, user: &UserRow) -> u64 {
        if user.is_admin {
            return self.all;
        }
        self.shared + self.by_user.get(&user.id).copied().unwrap_or_default()
    }
}

/// The sessions that a user sees, for those of the user's sockets that watch them.
#[derive(Clone)]
pub(crate) struct WatchedSessions {
    pub(crate) viewer: UserRow,
    /// The changes it includes, see [`WsHub::sessions_version`].
    pub(crate) version: u64,
    pub(crate) made: Instant,
    /// When it changes by itself, because a session is no longer taken to play.
    pub(crate) until: Option<DateTime<Utc>>,
    pub(crate) list: Value,
}

#[derive(Clone)]
pub struct WsHub {
    tx: broadcast::Sender<HubEvent>,
    started_at: DateTime<Utc>,
    sessions: Arc<Mutex<SessionSockets>>,
    changes: Arc<watch::Sender<SessionChanges>>,
    /// By user id. Locked while a list is made, so that several sockets of a user share it.
    pub(crate) watched: Arc<tokio::sync::Mutex<HashMap<String, WatchedSessions>>>,
}

impl Default for WsHub {
    fn default() -> Self {
        Self::new()
    }
}

impl WsHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            tx,
            started_at: Utc::now(),
            sessions: Arc::default(),
            changes: Arc::new(watch::channel(SessionChanges::default()).0),
            watched: Arc::default(),
        }
    }

    fn sessions(&self) -> MutexGuard<'_, SessionSockets> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that something changed in what `/Sessions` lists of the user's sessions. To be called
    /// once the change is stored.
    pub fn sessions_changed(&self, user_id: &str) {
        self.changes.send_modify(|c| {
            c.all += 1;
            *c.by_user.entry(user_id.to_string()).or_default() += 1;
        });
    }

    /// The same for a change that isn't to one user's sessions only.
    pub fn all_sessions_changed(&self) {
        self.changes.send_modify(|c| {
            c.all += 1;
            c.shared += 1;
        });
    }

    /// Grows with every change to the sessions that the user sees.
    pub(crate) fn sessions_version(&self, user: &UserRow) -> u64 {
        self.changes.borrow().version_for(user)
    }

    /// Adds a socket of `session_id`, which gets the session's messages through `tx`.
    fn register(
        &self,
        user_id: &str,
        session_id: &str,
        tx: mpsc::Sender<WsOutboundMessage>,
    ) -> SocketRegistration {
        let mut sessions = self.sessions();
        sessions.next_socket += 1;
        let socket = sessions.next_socket;
        sessions.by_session.entry(session_id.to_string()).or_default().push(SessionSocket {
            id: socket,
            tx,
            since: Instant::now(),
            heard: Instant::now(),
            role: Role::New(Instant::now()),
        });
        SocketRegistration {
            hub: self.clone(),
            user_id: user_id.to_string(),
            session_id: session_id.to_string(),
            socket,
        }
    }

    /// Whether the session has a player's socket open, so that it gets playback commands.
    pub fn is_connected(&self, session_id: &str) -> bool {
        self.sessions().has_players(session_id)
    }

    /// When the session's last player's socket closed; none while it has one, and if it had none lately.
    /// One that `uses_socket`s and has had none since the server started lost its last one by then.
    pub fn left_at(&self, session_id: &str, uses_socket: bool) -> Option<DateTime<Utc>> {
        let sessions = self.sessions();
        if sessions.has_players(session_id) {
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
            .filter(|s| s.role.is_players())
            .map(|s| s.heard.saturating_duration_since(s.since.max(sent)))
            .max()
            .unwrap_or_default()
    }

    /// Asks the player of one session for something, as upstream's `Playstate` message. A session
    /// without a player's socket doesn't get it.
    pub fn send_playstate(&self, session_id: &str, data: Value) {
        let message = playstate_message(data);
        let sessions = self.sessions();
        let sockets = sessions.by_session.get(session_id).into_iter().flatten();
        for socket in sockets.filter(|s| s.role.is_players()) {
            // Its queue is full (the client doesn't read), or the connection is just ending.
            if socket.tx.try_send(message.clone()).is_err() {
                warn!("a websocket took no playstate command; dropped");
            }
        }
    }

    fn publish(&self, audience: Audience, message_type: impl Into<String>, data: Option<Value>) {
        let message = WsOutboundMessage::new(message_type, data);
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
    WsOutboundMessage::new("Playstate", Some(data))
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
    description = "Messages are JSON as `{\"MessageType\": …, \"Data\": …}`. The client sends `KeepAlive` at least once a minute.\n\n`SessionsStart` with `Data` as `\"0,1000\"` (first delay and shortest interval in milliseconds) subscribes to the sessions: `Sessions` messages follow, at once and after every change, whose `Data` is what `GET /Sessions` gives this user and whose `OwnSessionId` is the client's own session. `SessionsStop` ends that.\n\nA socket on which `SessionsStart` comes within 5 s of its opening only watches the sessions: it doesn't make its session one that takes playback commands, and its closing doesn't say that the session's player is gone. If it sends `SessionsStop` and stays open for 5 s more, it counts as a player's from then on, as every other socket does from the start. `Playstate` messages, the playback commands for this session, go to its players' sockets. A `Stop` that the session hasn't answered goes to such a socket a second after it opened.",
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
    ws.on_upgrade(move |socket| handle_socket(socket, state, auth.user, auth.session))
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
    user: UserRow,
    session: SessionRow,
) {
    let session_id = session.id;
    debug!(user = %user.name, "websocket connected");
    let (mut sender, mut receiver) = socket.split();
    let rx = state.ws_hub.subscribe();
    let (direct_tx, direct_rx) = mpsc::channel(16);

    let hello = WsOutboundMessage::new("ForceKeepAlive", Some(json!(KEEP_ALIVE_SECS)));
    if let Ok(text) = serde_json::to_string(&hello) {
        let _ = sender.send(Message::Text(text.into())).await;
    }

    let registration = state.ws_hub.register(&user.id, &session_id, direct_tx.clone());
    let send_task = AbortOnDrop(tokio::spawn(pump_messages(sender, rx, direct_rx, user.id.clone())));

    let mut watching: Option<AbortOnDrop> = None;
    let opened_at = Instant::now();
    let mut had_held_stop = false;
    let mut silent_at = Instant::now() + SILENCE_LIMIT;
    loop {
        let decides_at = registration.decides_at();
        let is_new = matches!(registration.role(), Some(Role::New(_)));
        let frame = tokio::select! {
            frame = receiver.next() => frame,
            () = sleep_until(silent_at.into()) => break,
            () = sleep_until(decides_at.unwrap_or(silent_at).into()), if decides_at.is_some() => {
                registration.is_players();
                note_uses_socket(&state, &session_id).await;
                if !had_held_stop {
                    send_held_stop(&state, &session_id, &direct_tx).await;
                    had_held_stop = true;
                }
                continue;
            }
            () = sleep_until((opened_at + HELD_STOP_AFTER).into()), if !had_held_stop && is_new => {
                send_held_stop(&state, &session_id, &direct_tx).await;
                had_held_stop = true;
                continue;
            }
            // It ends by itself when the session is signed out.
            () = ended(&mut watching), if watching.is_some() => break,
        };
        let Some(Ok(frame)) = frame else { break };
        registration.heard();
        silent_at = Instant::now() + SILENCE_LIMIT;
        let inbound = match frame {
            Message::Text(text) => serde_json::from_str::<WsInboundMessage>(&text).ok(),
            Message::Close(_) => break,
            _ => None,
        };
        let Some(inbound) = inbound else { continue };
        match inbound.message_type.as_str() {
            "KeepAlive" => {
                // A full queue means the client is flooding; drop the reply.
                let _ = direct_tx.try_send(WsOutboundMessage::new("KeepAlive", None));
            }
            "SessionsStart" => {
                registration.watches();
                let pushes = push_sessions(
                    state.clone(),
                    session_id.clone(),
                    user.clone(),
                    PushTimes::parse(&inbound.data),
                    direct_tx.clone(),
                );
                watching = Some(AbortOnDrop(tokio::spawn(pushes)));
            }
            "SessionsStop" => {
                watching = None;
                registration.watched();
            }
            _ => {}
        }
    }

    // Closed before it was clear what it is for: it counts as a player's.
    if matches!(registration.role(), Some(Role::New(_))) {
        note_uses_socket(&state, &session_id).await;
    }
    drop(send_task);
}

/// Sends the stop that the session hasn't answered, if there is one: it may have been lost with the
/// session's last connection.
async fn send_held_stop(state: &AppState, session_id: &str, tx: &mpsc::Sender<WsOutboundMessage>) {
    if let Ok(Some(session)) = state.db.get_session_by_id(session_id).await
        && session.stop_requested_at.is_some()
    {
        let mut data = json!({ "Command": "Stop" });
        let taken_over_by = session.stop_taken_over_by.as_deref();
        if let Some(by) = taken_over_by.and_then(|by| serde_json::from_str::<Value>(by).ok()) {
            data["TakenOverBy"] = by;
        }
        let _ = tx.try_send(playstate_message(data));
    }
}

/// Notes for good that the session has a player with a socket.
async fn note_uses_socket(state: &AppState, session_id: &str) {
    if let Err(err) = state.db.mark_session_uses_socket(session_id).await {
        warn!(error = %err, "couldn't note the session's websocket");
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Waits for the task's end.
async fn ended(task: &mut Option<AbortOnDrop>) {
    match task {
        Some(task) => {
            let _ = (&mut task.0).await;
        }
        None => std::future::pending().await,
    }
}

/// When a client wants the sessions: after a first delay, and then at most once per interval.
#[derive(Debug, PartialEq)]
struct PushTimes {
    first_after: Duration,
    interval: Duration,
}

impl PushTimes {
    /// Reads upstream's `Data` of `SessionsStart`, as `0,1000`: both in milliseconds.
    fn parse(data: &Value) -> Self {
        let (first_after, interval) = data
            .as_str()
            .and_then(|text| text.split_once(','))
            .and_then(|(first, interval)| {
                Some((first.trim().parse().ok()?, interval.trim().parse().ok()?))
            })
            .unwrap_or((0, 1000));
        Self {
            first_after: Duration::from_millis(u64::min(first_after, 60_000)),
            interval: Duration::from_millis(u64::clamp(interval, 500, 60_000)),
        }
    }
}

/// Sends the sessions that `user` sees, now and after every change, until the session that watches
/// them is signed out or its socket closes. Changes within the interval go out together at its end,
/// so the last message always shows the latest state.
async fn push_sessions(
    state: AppState,
    session_id: String,
    user: UserRow,
    times: PushTimes,
    tx: mpsc::Sender<WsOutboundMessage>,
) {
    let mut changes = state.ws_hub.changes.subscribe();
    tokio::time::sleep(times.first_after).await;
    loop {
        // A client that reads slowly gets fewer lists, and keeps room for commands.
        while tx.capacity() <= tx.max_capacity() / 2 {
            tokio::time::sleep(times.interval).await;
        }
        let watched = match crate::routes::sessions::watched_sessions(&state, &session_id, &user).await
        {
            Ok(Some(watched)) => watched,
            Ok(None) => return,
            Err(err) => {
                warn!(error = ?err, "couldn't list the sessions for a websocket");
                tokio::time::sleep(times.interval).await;
                continue;
            }
        };
        let message = WsOutboundMessage {
            own_session_id: Some(session_id.clone()),
            ..WsOutboundMessage::new("Sessions", Some(watched.list))
        };
        if tx.send(message).await.is_err() {
            return;
        }
        let sent = Instant::now();
        // The list also changes when a session that isn't heard from is no longer taken to play.
        let lapses = watched.until.map(|until| {
            (until - Utc::now()).to_std().unwrap_or_default() + Duration::from_millis(20)
        });
        let changed = changes.wait_for(|c| c.version_for(&watched.viewer) != watched.version);
        tokio::select! {
            changed = changed => if changed.is_err() { return },
            () = tokio::time::sleep(lapses.unwrap_or_default()), if lapses.is_some() => {}
        }
        sleep_until((sent + times.interval).into()).await;
    }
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
        let socket = hub.register("u1", "s1", tx);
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
        let first = hub.register("u1", "s1", first_tx);
        let second = hub.register("u1", "s1", second_tx);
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
        let _third = hub.register("u1", "s1", tx);
        assert!(hub.left_at("s1", true).is_none(), "it is back");
    }

    /// Lets the time pass in which a socket decides what it is for.
    fn decide(socket: &SocketRegistration) {
        assert!(socket.decides_at().is_some());
        socket.is_players();
        assert!(socket.decides_at().is_none());
    }

    #[test]
    fn a_socket_that_watches_says_nothing_about_the_player() {
        let hub = WsHub::new();
        let (tx, mut rx) = mpsc::channel(4);
        let player = hub.register("u1", "s1", tx.clone());
        decide(&player);
        let home = hub.register("u1", "s1", tx.clone());
        home.watches();
        assert!(home.decides_at().is_none(), "it stays one");
        drop(player);
        assert!(!hub.is_connected("s1"), "only the home page is open");
        let left = hub.left_at("s1", true).expect("the player is gone");
        assert_eq!(hub.received_for("s1", Duration::from_secs(40)), Duration::ZERO);

        // Neither another home page, opened or closed, nor the end of a subscription changes that.
        let second = hub.register("u1", "s1", tx.clone());
        second.watches();
        assert_eq!(hub.left_at("s1", true), Some(left));
        drop(second);
        home.watched();
        assert!(!hub.is_connected("s1"));
        assert_eq!(hub.left_at("s1", true), Some(left));
        hub.send_playstate("s1", json!({ "Command": "Stop" }));
        assert!(rx.try_recv().is_err(), "there is no player to stop");
        drop(home);
        assert_eq!(hub.left_at("s1", true), Some(left));
        assert!(hub.sessions().by_session.is_empty());
    }

    #[test]
    fn one_socket_can_watch_first_and_be_a_players_then() {
        let hub = WsHub::new();
        let (tx, _rx) = mpsc::channel(4);
        let socket = hub.register("u1", "s1", tx);
        assert!(hub.is_connected("s1"), "until it says otherwise");
        socket.watches();
        socket.watched();
        assert!(!hub.is_connected("s1"));
        decide(&socket);
        assert!(hub.is_connected("s1"));
        // Upstream's dashboard, while the page has a player.
        socket.watches();
        socket.watched();
        assert_eq!(socket.role(), Some(Role::Player));
        assert!(hub.left_at("s1", true).is_none());
        drop(socket);
        assert!(hub.left_at("s1", false).is_some());
    }

    #[test]
    fn a_change_is_told_to_those_who_see_the_session() {
        let hub = WsHub::new();
        let user = |id: &str, is_admin| UserRow { id: id.into(), is_admin, ..Default::default() };
        let (admin, bob, eve) = (user("admin", true), user("bob", false), user("eve", false));
        let versions = || [&admin, &bob, &eve].map(|u| hub.sessions_version(u));
        assert_eq!(versions(), [0, 0, 0]);
        hub.sessions_changed("bob");
        assert_eq!(versions(), [1, 1, 0]);
        hub.all_sessions_changed();
        assert_eq!(versions(), [2, 2, 1]);
    }

    #[test]
    fn odd_push_times_are_replaced() {
        let times = |data: Value| {
            let t = PushTimes::parse(&data);
            (t.first_after.as_millis(), t.interval.as_millis())
        };
        assert_eq!(times(json!("0,1500")), (0, 1500));
        assert_eq!(times(json!(" 200, 2000 ")), (200, 2000));
        assert_eq!(times(json!("0,1")), (0, 500));
        assert_eq!(times(json!("99999999,99999999")), (60_000, 60_000));
        for odd in [json!(null), json!(""), json!("5"), json!("-1,x"), json!(7), json!([0, 1])] {
            assert_eq!(times(odd), (0, 1000));
        }
    }

    #[test]
    fn a_restarted_server_waits_for_the_sockets_there_were() {
        let hub = WsHub::new();
        assert_eq!(hub.left_at("s1", true), Some(hub.started_at));
        assert_eq!(hub.left_at("s1", false), None, "it never had one");
        let (tx, _rx) = mpsc::channel(4);
        let _socket = hub.register("u1", "s1", tx);
        assert_eq!(hub.left_at("s1", true), None);
    }

    #[test]
    fn a_socket_closed_for_its_silence_left_when_it_was_last_heard_from() {
        let hub = WsHub::new();
        let (tx, _rx) = mpsc::channel(4);
        let socket = hub.register("u1", "s1", tx);
        let heard = Instant::now().checked_sub(SILENCE_LIMIT + Duration::from_secs(5)).unwrap();
        hub.sessions().by_session.get_mut("s1").unwrap()[0].heard = heard;
        drop(socket);
        let ago = Utc::now() - hub.left_at("s1", true).unwrap();
        assert!((94..=96).contains(&ago.num_seconds()), "{ago:?}");
    }
}
