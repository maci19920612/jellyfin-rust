mod common;

use std::net::SocketAddr;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use http::Method;
use jf_api::ws::{pump_messages, WsHub};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use common::TestHarness;

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn serve(h: &TestHarness) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = h.app.clone();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    addr
}

/// Creates a second user and returns (admin token, bob token).
async fn two_users(h: &TestHarness) -> (String, String) {
    let (admin, _) = h.complete_setup_and_login().await;
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&admin),
            Some(json!({ "Name": "bob", "Password": "bob-pw" })),
        )
        .await;
    assert_eq!(st, http::StatusCode::OK);
    let (st, auth) = h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": "bob", "Pw": "bob-pw" })),
        )
        .await;
    assert_eq!(st, http::StatusCode::OK);
    let bob = auth["AccessToken"].as_str().unwrap().to_string();
    (admin, bob)
}

/// Connects and consumes the initial ForceKeepAlive greeting.
async fn connect(addr: SocketAddr, token: &str) -> Client {
    let url = format!("ws://{addr}/socket?api_key={token}");
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let hello = next_msg(&mut ws, 2000).await.expect("greeting");
    assert_eq!(hello["MessageType"], "ForceKeepAlive");
    ws
}

async fn next_msg(ws: &mut Client, ms: u64) -> Option<Value> {
    loop {
        match tokio::time::timeout(Duration::from_millis(ms), ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => return serde_json::from_str(t.as_str()).ok(),
            Ok(Some(Ok(_))) => continue,
            _ => return None,
        }
    }
}

#[tokio::test]
async fn keepalive_not_broadcast() {
    let h = TestHarness::new("ws_keepalive").await;
    let (admin, bob) = two_users(&h).await;
    let addr = serve(&h).await;
    let mut a = connect(addr, &admin).await;
    let mut b = connect(addr, &bob).await;

    a.send(Message::Text(json!({ "MessageType": "KeepAlive" }).to_string().into()))
        .await
        .unwrap();

    let reply = next_msg(&mut a, 2000).await.expect("sender gets a KeepAlive");
    assert_eq!(reply["MessageType"], "KeepAlive");
    assert!(next_msg(&mut a, 300).await.is_none(), "exactly one reply");
    assert!(next_msg(&mut b, 500).await.is_none(), "other client sees nothing");
}

#[tokio::test]
async fn syncplay_events_only_to_members() {
    let h = TestHarness::new("ws_syncplay").await;
    let (admin, bob) = two_users(&h).await;
    let addr = serve(&h).await;
    let mut a = connect(addr, &admin).await;
    let mut b = connect(addr, &bob).await;

    let (st, _) = h
        .json_req(Method::POST, "/SyncPlay/New", Some(&admin), Some(json!({})))
        .await;
    assert_eq!(st, http::StatusCode::OK);
    let (st, _) = h
        .json_req(Method::POST, "/SyncPlay/Pause", Some(&admin), None)
        .await;
    assert_eq!(st, http::StatusCode::NO_CONTENT);

    let first = next_msg(&mut a, 2000).await.expect("member gets group event");
    assert_eq!(first["MessageType"], "SyncPlayGroupUpdate");
    let second = next_msg(&mut a, 2000).await.expect("member gets command");
    assert_eq!(second["MessageType"], "SyncPlayCommand");
    assert!(next_msg(&mut b, 500).await.is_none(), "non-member sees nothing");
}

#[tokio::test]
async fn lagged_client_keeps_receiving() {
    let hub = WsHub::new();
    let rx = hub.subscribe();
    // Overflow the 256-message channel before the consumer runs.
    for _ in 0..300 {
        hub.broadcast("Filler", None);
    }
    let (sink, mut out) = futures::channel::mpsc::unbounded::<axum::extract::ws::Message>();
    let (_direct_tx, direct_rx) = tokio::sync::mpsc::channel(4);
    tokio::spawn(pump_messages(sink, rx, direct_rx, "u1".to_string()));

    // Let the loop hit the Lagged error, then send a fresh message.
    tokio::time::sleep(Duration::from_millis(200)).await;
    hub.broadcast("After", None);

    let found = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(axum::extract::ws::Message::Text(t)) = out.next().await {
            if t.as_str().contains("\"After\"") {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(found, Ok(true), "message after the lag is delivered");
}
