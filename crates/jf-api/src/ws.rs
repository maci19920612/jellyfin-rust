use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use futures::{SinkExt, StreamExt};
use jf_db::new_id;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tracing::debug;

use crate::extractors::MaybeAuthUser;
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

#[derive(Clone)]
pub struct WsHub {
    tx: broadcast::Sender<WsOutboundMessage>,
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

    pub fn broadcast(&self, message_type: impl Into<String>, data: Option<Value>) {
        let msg = WsOutboundMessage {
            message_type: message_type.into(),
            message_id: new_id(),
            data,
        };
        let _ = self.tx.send(msg);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WsOutboundMessage> {
        self.tx.subscribe()
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/socket", get(ws_handler))
        .route("/embywebsocket", get(ws_handler))
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    auth: MaybeAuthUser,
    State(state): State<AppState>,
) -> Response {
    let user_name = auth
        .0
        .as_ref()
        .map(|a| a.user.name.clone())
        .unwrap_or_else(|| "anonymous".to_string());
    ws.on_upgrade(move |socket| handle_socket(socket, state, user_name))
}

async fn handle_socket(socket: WebSocket, state: AppState, user_name: String) {
    debug!(user = %user_name, "websocket connected");
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.ws_hub.subscribe();

    let hello = WsOutboundMessage {
        message_type: "ForceKeepAlive".to_string(),
        message_id: new_id(),
        data: Some(json!(60)),
    };
    if let Ok(text) = serde_json::to_string(&hello) {
        let _ = sender.send(Message::Text(text.into())).await;
    }

    let send_task = tokio::spawn(async move {
        while let Ok(msg) = rx.recv().await {
            if let Ok(text) = serde_json::to_string(&msg)
                && sender.send(Message::Text(text.into())).await.is_err()
            {
                break;
            }
        }
    });

    while let Some(Ok(frame)) = receiver.next().await {
        match frame {
            Message::Text(text) => {
                if let Ok(inbound) = serde_json::from_str::<WsInboundMessage>(&text)
                    && inbound.message_type == "KeepAlive"
                {
                    state.ws_hub.broadcast("KeepAlive", None);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    send_task.abort();
}
