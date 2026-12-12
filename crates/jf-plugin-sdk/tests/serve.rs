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
    let (client_io, peer_io) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(client_io);
    let (client, _reader) = jf_plugin_sdk::client::RpcClient::spawn(read, write, Arc::new(|_, _| {}));
    let pending = client.request::<GetResult>(methods::METADATA_GET, get("x", 0), None);
    let peer_dies = async {
        let mut peer = tokio::io::BufReader::new(peer_io);
        let mut line = String::new();
        tokio::io::AsyncBufReadExt::read_line(&mut peer, &mut line).await.unwrap();
        assert!(line.contains("metadata.get"));
        drop(peer); // the plugin goes away without answering
    };
    let (r, ()) = tokio::join!(pending, peer_dies);
    assert!(matches!(r, Err(ClientError::Closed)), "{r:?}");
    assert!(client.is_closed());
}

/// Runs `serve_on` over `input` (whole lines) and returns the answers it wrote, by id.
async fn serve_lines(input: &str) -> std::collections::BTreeMap<i64, Value> {
    let (plugin_out, mut host_in) = tokio::io::duplex(1 << 16);
    let reader = std::io::Cursor::new(input.as_bytes().to_vec());
    let served = tokio::spawn(jf_plugin_sdk::serve::serve_on(Arc::new(Echo::default()), reader, plugin_out));
    let mut written = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut host_in, &mut written).await.unwrap();
    served.await.unwrap().unwrap();
    written
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .map(|v| (v["id"].as_i64().unwrap(), v))
        .collect()
}

#[tokio::test]
async fn requests_in_flight_at_end_of_input_are_answered() {
    let answers = serve_lines(concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}"#, "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"metadata.get","params":{"kind":"Series","lookup":{"name":"Slow","indexNumber":50}}}"#, "\n",
    ))
    .await;
    assert_eq!(answers[&1]["result"]["ready"], true);
    assert_eq!(answers[&2]["result"]["item"]["name"], "Slow");
}

#[tokio::test]
async fn exit_answers_what_is_ready_and_cancels_the_rest() {
    let answers = serve_lines(concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}"#, "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"metadata.get","params":{"kind":"Series","lookup":{"name":"Hang","indexNumber":60000}}}"#, "\n",
        r#"{"jsonrpc":"2.0","method":"exit"}"#, "\n",
    ))
    .await;
    assert_eq!(answers[&1]["result"]["ready"], true, "{answers:?}");
    assert_eq!(answers[&2]["error"]["code"], error_codes::REQUEST_CANCELLED, "{answers:?}");
}

/// A segment provider: an Intro for every episode.
struct Segments;

impl Plugin for Segments {
    async fn initialize(&self, _params: InitializeParams, _ctx: Context) -> Result<InitializeResult, RpcError> {
        Ok(InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![Capability::Segments],
            ready: true,
            message: None,
        })
    }

    async fn get_segments(&self, params: SegmentsParams, _ctx: Context) -> Result<SegmentsResult, RpcError> {
        if params.kind != ItemKind::Episode {
            return Ok(SegmentsResult::default());
        }
        let end = params.chapters.get(1).map(|c| c.start_ticks).unwrap_or(30 * TICKS_PER_SECOND);
        Ok(SegmentsResult { segments: vec![SegmentInfo { segment_type: SegmentType::Intro, start_ticks: 0, end_ticks: end }] })
    }
}

#[tokio::test]
async fn segments_get_reaches_the_plugin() {
    let h = harness(Segments);
    let params = json!({
        "kind": "Episode",
        "lookup": { "name": "Show - S01E03", "indexNumber": 3, "parentIndexNumber": 1 },
        "runtimeTicks": 1_800_000_000i64,
        "chapters": [{ "startTicks": 0, "name": "Chapter 01" }, { "startTicks": 450_000_000i64, "name": "Chapter 02" }]
    });
    let r: Value = h.client.request(methods::SEGMENTS_GET, params, None).await.unwrap();
    assert_eq!(r, json!({ "segments": [{ "type": "Intro", "startTicks": 0, "endTicks": 450_000_000i64 }] }));
}

#[tokio::test]
async fn plugins_without_segments_answer_method_not_found() {
    let h = harness(Echo::default());
    let err = h
        .client
        .request::<Value>(methods::SEGMENTS_GET, json!({ "kind": "Movie" }), None)
        .await
        .unwrap_err();
    let ClientError::Rpc(e) = err else { panic!("{err:?}") };
    assert_eq!(e.code, error_codes::METHOD_NOT_FOUND);
}
