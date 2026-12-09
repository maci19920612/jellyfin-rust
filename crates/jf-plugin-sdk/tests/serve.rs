//! The plugin-side serve loop and the client, driven through the in-process harness.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use jf_plugin_sdk::client::ClientError;
use jf_plugin_sdk::serve::{Context, Plugin};
use jf_plugin_sdk::testing::harness;
use jf_plugin_sdk::*;
use serde_json::{json, Value};

#[derive(Default)]
struct Echo {
    saw_cancel: Arc<AtomicBool>,
}

impl Plugin for Echo {
    async fn initialize(
        &self,
        _params: InitializeParams,
        _ctx: Context,
    ) -> Result<InitializeResult, RpcError> {
        Ok(InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![Capability::Metadata],
            ready: true,
            message: None,
        })
    }

    async fn get_metadata(&self, params: GetParams, ctx: Context) -> Result<GetResult, RpcError> {
        let ms = params.lookup.index_number.unwrap_or(0) as u64;
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(ms)) => {}
            _ = ctx.cancel.cancelled() => {
                self.saw_cancel.store(true, Ordering::SeqCst);
                return Err(RpcError::cancelled());
            }
        }
        Ok(GetResult {
            item: Some(ItemMetadata { name: Some(params.lookup.name), ..Default::default() }),
        })
    }

    async fn run_task(&self, _params: TaskRunParams, ctx: Context) -> Result<TaskRunResult, RpcError> {
        ctx.report_progress(50.0);
        Ok(TaskRunResult { refresh: vec![], message: Some("done".into()) })
    }
}

fn get(name: &str, sleep_ms: i32) -> GetParams {
    GetParams {
        kind: ItemKind::Series,
        lookup: Lookup { name: name.into(), index_number: Some(sleep_ms), ..Default::default() },
        language: "en".into(),
    }
}

#[tokio::test]
async fn initialize_round_trips() {
    let h = harness(Echo::default());
    let r: InitializeResult = h
        .client
        .request(methods::INITIALIZE, InitializeParams::default(), None)
        .await
        .unwrap();
    assert!(r.ready);
    assert_eq!(r.capabilities, vec![Capability::Metadata]);
}

#[tokio::test]
async fn answers_may_arrive_out_of_order() {
    let h = harness(Echo::default());
    let slow = h.client.request::<GetResult>(methods::METADATA_GET, get("slow", 200), None);
    let fast = h.client.request::<GetResult>(methods::METADATA_GET, get("fast", 10), None);
    let (slow, fast) = tokio::join!(slow, fast);
    assert_eq!(slow.unwrap().item.unwrap().name.as_deref(), Some("slow"));
    assert_eq!(fast.unwrap().item.unwrap().name.as_deref(), Some("fast"));
}

#[tokio::test]
async fn unknown_method_is_method_not_found() {
    let h = harness(Echo::default());
    let r = h.client.request::<Value>("nope", json!({}), None).await;
    match r {
        Err(ClientError::Rpc(e)) => assert_eq!(e.code, error_codes::METHOD_NOT_FOUND),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn an_unimplemented_capability_is_method_not_found() {
    let h = harness(Echo::default());
    let params = SearchParams {
        kind: ItemKind::Series,
        name: "x".into(),
        year: None,
        provider_ids: Default::default(),
        language: "en".into(),
    };
    let r = h.client.request::<Value>(methods::METADATA_SEARCH, params, None).await;
    assert!(matches!(r, Err(ClientError::Rpc(e)) if e.code == error_codes::METHOD_NOT_FOUND));
}

#[tokio::test]
async fn timeout_cancels_the_request() {
    let plugin = Echo::default();
    let saw_cancel = plugin.saw_cancel.clone();
    let h = harness(plugin);
    let r = h
        .client
        .request::<GetResult>(methods::METADATA_GET, get("x", 5000), Some(Duration::from_millis(50)))
        .await;
    assert!(matches!(r, Err(ClientError::Timeout)), "{r:?}");
    for _ in 0..50 {
        if saw_cancel.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the plugin never saw the cancellation");
}

#[tokio::test]
async fn progress_reaches_the_client() {
    let mut h = harness(Echo::default());
    let params = TaskRunParams { key: "t".into(), last_run_utc: None, progress_token: "p1".into() };
    let r: TaskRunResult = h.client.request(methods::TASKS_RUN, params, None).await.unwrap();
    assert_eq!(r.message.as_deref(), Some("done"));
    let (method, params) = h.notifications.recv().await.unwrap();
    assert_eq!(method, methods::PROGRESS);
    assert_eq!(params, json!({"token": "p1", "percent": 50.0}));
}

#[tokio::test]
async fn malformed_line_gets_parse_error_and_loop_continues() {
    let h = harness(Echo::default());
    h.client.write_raw(b"junk\n").await.unwrap();
    let r: GetResult = h.client.request(methods::METADATA_GET, get("still here", 0), None).await.unwrap();
    assert_eq!(r.item.unwrap().name.as_deref(), Some("still here"));
}

#[tokio::test]
async fn client_fails_pending_requests_when_the_peer_closes() {
    let h = harness(Echo::default());
    let pending = h.client.request::<GetResult>(methods::METADATA_GET, get("x", 5000), None);
    let closer = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        h.client.notify(methods::EXIT, Value::Null).await.unwrap();
    };
    let (r, ()) = tokio::join!(pending, closer);
    assert!(matches!(r, Err(ClientError::Closed)), "{r:?}");
    assert!(h.client.is_closed());
}
