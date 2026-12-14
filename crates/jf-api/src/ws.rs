use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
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

#[derive(Clone)]
pub struct WsHub {
    tx: broadcast::Sender<HubEvent>,
}

impl Default for WsHub {
    fn default() -> Self {
        Self::new()
    }
}

impl WsHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self { tx }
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
    ws.on_upgrade(move |socket| handle_socket(socket, state, user_id, user_name))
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


/// Forwards hub events addressed to `user_id`, plus direct replies, to `sink`. A client that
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

async fn handle_socket(socket: WebSocket, state: AppState, user_id: String, user_name: String) {
    debug!(user = %user_name, "websocket connected");
    let (mut sender, mut receiver) = socket.split();
    let rx = state.ws_hub.subscribe();
    let (direct_tx, direct_rx) = mpsc::channel(16);

    let hello = WsOutboundMessage {
        message_type: "ForceKeepAlive".to_string(),
        message_id: new_id(),
        data: Some(json!(60)),
    };
    if let Ok(text) = serde_json::to_string(&hello) {
        let _ = sender.send(Message::Text(text.into())).await;
    }

    let send_task = tokio::spawn(pump_messages(sender, rx, direct_rx, user_id));

    while let Some(Ok(frame)) = receiver.next().await {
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
