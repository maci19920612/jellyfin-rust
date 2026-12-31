//! The plugin host: starting, calling, supervising and stopping plugin processes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use jf_db::Db;
use jf_plugin_sdk::*;
use jf_plugins::host::{HostError, Launcher, PluginHost, RuntimeStatus, Timings};
use serde_json::{json, Value};

const ID: &str = "00000000-0000-4000-8000-000000000001";

fn temp_dir(name: &str) -> PathBuf {
    // The clock can repeat between parallel tests, so a counter keeps names apart.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "jf-host-{name}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn manifest() -> String {
    json!({
        "id": ID,
        "name": "Test plugin",
        "version": "1.0.0",
        "entry": "jf-test-plugin",
        "providerName": "Test provider",
        "capabilities": ["metadata", "images", "episodeList", "tasks", "segments"],
        "kinds": ["Series", "Season", "Episode", "Movie", "Person"],
        "providerIds": [{ "key": "Test", "name": "Test", "kinds": ["Series", "Episode"] }],
        "displayOrders": [{ "id": "official", "name": "Aired" }, { "id": "dvd", "name": "DVD" }],
        "tasks": [{ "key": "Touch", "name": "Touch" }],
        "settings": [
            { "key": "mode", "label": "Mode", "type": "text", "default": "ok" },
            { "key": "apiKey", "label": "API key", "type": "secret" }
        ]
    })
    .to_string()
}

/// A database with the test plugin installed under `root/plugins`, enabled (new plugins start
/// disabled), and its settings stored.
async fn setup(name: &str, settings: Value) -> (Db, PathBuf) {
    let root = temp_dir(name);
    let dir = root.join("plugins").join("test");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.json"), manifest()).unwrap();
    std::fs::copy(jf_plugins::test_support::test_plugin_path(), dir.join("jf-test-plugin")).unwrap();
    let db = jf_db::connect_in_memory().await.unwrap();
    let found = jf_plugins::discover(None, &root.join("plugins"));
    assert!(found[0].problems.is_empty(), "{:?}", found[0].problems);
    jf_plugins::sync_registry(&db, &found).await.unwrap();
    db.set_plugin_status(ID, "Active").await.unwrap();
    db.set_plugin_config(ID, &settings.to_string()).await.unwrap();
    (db, root)
}

fn fast() -> Timings {
    Timings {
        call_timeout: Duration::from_secs(5),
        backoff: vec![Duration::from_millis(50)],
        ..Timings::default()
    }
}

fn host(db: &Db, root: &Path, timings: Timings) -> PluginHost {
    PluginHost::new(
        db.clone(),
        Launcher::Direct,
        root.join("plugin-data"),
        ServerInfo { name: "test".into(), version: "0".into() },
        "en".into(),
        "US".into(),
    )
    .with_timings(timings)
}

fn get(name: &str, sleep_ms: Option<i32>) -> GetParams {
    GetParams {
        kind: ItemKind::Series,
        lookup: Lookup { name: name.into(), index_number: sleep_ms, ..Default::default() },
        language: "en".into(),
    }
}

async fn wait_until<F: Fn(&RuntimeStatus) -> bool>(host: &PluginHost, f: F) -> RuntimeStatus {
    for _ in 0..200 {
        let s = host.runtime_status(ID).await;
        if f(&s) {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    host.runtime_status(ID).await
}

fn running(s: &RuntimeStatus) -> bool {
    matches!(s, RuntimeStatus::Running { .. })
}

#[tokio::test]
async fn starts_and_answers_metadata() {
    let (db, root) = setup("ok", json!({"mode": "ok"})).await;
    let host = host(&db, &root, fast());
    host.start_all().await;
    let r = host.get_metadata(ID, get("Show", None)).await.unwrap().unwrap();
    assert_eq!(r.name.as_deref(), Some("Show (test)"));
    let active = host.active().await;
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].provider_name, "Test provider");
    assert!(active[0].capabilities.contains(&Capability::EpisodeList));
    assert!(root.join("plugin-data").join("00000000000040008000000000000001").is_dir());
    host.shutdown_all().await;
}

#[tokio::test]
async fn eight_requests_in_flight_more_queue() {
    let (db, root) = setup("inflight", json!({"mode": "hang"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    let calls = (0..12).map(|i| {
        let host = host.clone();
        async move { host.get_metadata(ID, get(&format!("s{i}"), Some(150))).await }
    });
    for r in futures::future::join_all(calls).await {
        r.unwrap();
    }
    let params = SearchParams {
        kind: ItemKind::Series,
        name: String::new(),
        year: None,
        provider_ids: Default::default(),
        language: "en".into(),
    };
    let max: usize = host.search(ID, params).await.unwrap()[0].name.parse().unwrap();
    assert!((2..=8).contains(&max), "max in flight {max}");
    host.shutdown_all().await;
}

#[tokio::test]
async fn call_timeout_fails_the_call_but_keeps_the_plugin() {
    let (db, root) = setup("timeout", json!({"mode": "hang"})).await;
    let host = host(&db, &root, Timings { call_timeout: Duration::from_millis(200), ..fast() });
    host.start(ID).await.unwrap();
    let r = host.get_metadata(ID, get("slow", Some(5000))).await;
    assert!(matches!(r, Err(HostError::Timeout)), "{r:?}");
    let r = host.get_metadata(ID, get("quick", Some(10))).await.unwrap();
    assert!(r.is_some());
    host.shutdown_all().await;
}

#[tokio::test]
async fn crash_restarts_with_backoff() {
    let (db, root) = setup("crash", json!({"mode": "crash-after-first"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    assert!(host.get_metadata(ID, get("one", None)).await.is_ok());
    let r = host.get_metadata(ID, get("two", None)).await;
    assert!(matches!(r, Err(HostError::Unavailable(_))), "{r:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let s = wait_until(&host, running).await;
    assert!(running(&s), "{s:?}");
    assert!(host.get_metadata(ID, get("three", None)).await.is_ok());
    host.shutdown_all().await;
}

#[tokio::test]
async fn start_says_why_the_plugin_did_not_start() {
    let (db, root) = setup("startreason", json!({"mode": "crash-on-init"})).await;
    let host = host(&db, &root, Timings { backoff: vec![Duration::from_secs(30)], ..fast() });
    match host.start(ID).await {
        Err(HostError::Unavailable(reason)) => assert!(reason.contains("exited"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(host.runtime_status(ID).await, RuntimeStatus::Backoff { .. }));
    host.shutdown_all().await;
}

#[tokio::test]
async fn three_crashes_in_window_mark_malfunctioned() {
    let (db, root) = setup("crashloop", json!({"mode": "crash-on-init"})).await;
    let host = host(&db, &root, fast());
    let _ = host.start(ID).await;
    let s = wait_until(&host, |s| matches!(s, RuntimeStatus::Malfunctioned { .. })).await;
    assert!(matches!(s, RuntimeStatus::Malfunctioned { .. }), "{s:?}");
    let row = db.get_plugin(ID).await.unwrap().unwrap();
    assert_eq!(row.status, "Malfunctioned");
    assert!(row.last_error.is_some());
    assert!(host.active().await.is_empty());
}

#[tokio::test]
async fn garbage_stdout_restarts_the_plugin() {
    let (db, root) = setup("garbage", json!({"mode": "garbage"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    let r = host.get_metadata(ID, get("x", None)).await;
    assert!(matches!(r, Err(HostError::Unavailable(_))), "{r:?}");
    let s = wait_until(&host, running).await;
    assert!(running(&s), "the plugin was restarted: {s:?}");
    host.shutdown_all().await;
}

#[tokio::test]
async fn oversized_message_restarts_the_plugin() {
    let (db, root) = setup("huge", json!({"mode": "huge"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    let r = host.get_metadata(ID, get("x", None)).await;
    assert!(matches!(r, Err(HostError::Unavailable(_))), "{r:?}");
    let s = wait_until(&host, running).await;
    assert!(running(&s), "{s:?}");
    host.shutdown_all().await;
}

#[tokio::test]
async fn stderr_is_kept_short_and_the_plugin_keeps_working() {
    let (db, root) = setup("stderr", json!({"mode": "stderr-flood"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    assert!(host.get_metadata(ID, get("x", None)).await.is_ok());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let tail = host.stderr_tail(ID).await;
    assert!(!tail.is_empty() && tail.len() <= 20, "{}", tail.len());
    assert!(tail.iter().all(|l| l.len() <= 4096));
    host.shutdown_all().await;
}

#[test]
fn stderr_limiter_allows_100_lines_per_second() {
    use jf_plugins::host::LineLimiter;
    let start = std::time::Instant::now();
    let mut l = LineLimiter::new(100);
    let allowed = (0..1000).filter(|_| l.allow(start)).count();
    assert_eq!(allowed, 100);
    assert!(l.allow(start + Duration::from_millis(1001)));
    assert_eq!(l.take_dropped(), 900);
}

#[test]
fn long_stderr_lines_are_cut_at_4_kib_on_a_char_boundary() {
    let line = "é".repeat(3000);
    let cut = jf_plugins::host::cut_line(&line);
    assert!(cut.len() <= 4096);
    assert!(line.starts_with(cut));
}

#[tokio::test]
async fn rejected_settings_keep_old_ones() {
    let (db, root) = setup("reject", json!({"mode": "reject-config", "apiKey": "old"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    let r = host.configure(ID, json!({"mode": "reject-config", "apiKey": "new"})).await;
    match r {
        Err(HostError::Rejected(fields)) => assert!(fields.contains_key("apiKey")),
        other => panic!("{other:?}"),
    }
    let row = db.get_plugin(ID).await.unwrap().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&row.config_json).unwrap()["apiKey"], "old");
    host.shutdown_all().await;
}

#[tokio::test]
async fn accepted_settings_are_stored_and_the_plugin_restarts() {
    let (db, root) = setup("accept", json!({"mode": "not-ready"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    assert!(host.active().await.is_empty());
    host.configure(ID, json!({"mode": "ok", "apiKey": "k"})).await.unwrap();
    let row = db.get_plugin(ID).await.unwrap().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&row.config_json).unwrap()["apiKey"], "k");
    let s = wait_until(&host, |s| matches!(s, RuntimeStatus::Running { ready: true, .. })).await;
    assert!(matches!(s, RuntimeStatus::Running { ready: true, .. }), "{s:?}");
    host.shutdown_all().await;
}

#[tokio::test]
async fn not_ready_plugin_is_not_active() {
    let (db, root) = setup("notready", json!({"mode": "not-ready"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    let s = host.runtime_status(ID).await;
    match s {
        RuntimeStatus::Running { ready, message } => {
            assert!(!ready);
            assert_eq!(message.as_deref(), Some("API key missing"));
        }
        other => panic!("{other:?}"),
    }
    assert!(host.active().await.is_empty());
    let r = host.get_metadata(ID, get("x", None)).await;
    assert!(matches!(r, Err(HostError::NotConfigured(_))), "{r:?}");
    host.shutdown_all().await;
}

#[tokio::test]
async fn tasks_report_progress() {
    let (db, root) = setup("task", json!({"mode": "ok"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    let params = TaskRunParams { key: "Touch".into(), last_run_utc: None, progress_token: String::new() };
    let r = host
        .run_task(ID, params, std::sync::Arc::new(move |p| seen2.lock().unwrap().push(p)))
        .await
        .unwrap();
    assert_eq!(r.message.as_deref(), Some("ran Touch"));
    assert_eq!(*seen.lock().unwrap(), vec![50.0]);
    host.shutdown_all().await;
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_stops_processes() {
    let (db, root) = setup("shutdown", json!({"mode": "ok"})).await;
    let host = host(&db, &root, fast());
    host.start(ID).await.unwrap();
    let pid = host.pid(ID).await.expect("running");
    host.shutdown_all().await;
    // SAFETY: signal 0 only checks that the process exists.
    let alive = unsafe { libc::kill(pid as i32, 0) } == 0;
    assert!(!alive, "process {pid} still runs");
    assert!(matches!(host.runtime_status(ID).await, RuntimeStatus::Stopped));
}

#[tokio::test]
async fn disabled_plugins_are_not_started() {
    let (db, root) = setup("disabled", json!({"mode": "ok"})).await;
    db.set_plugin_status(ID, "Disabled").await.unwrap();
    let host = host(&db, &root, fast());
    host.start_all().await;
    assert!(matches!(host.runtime_status(ID).await, RuntimeStatus::Stopped));
}

#[tokio::test]
async fn answers_segments() {
    let intro = json!([{ "type": "Intro", "startTicks": 200_000_000i64, "endTicks": 500_000_000i64 }]);
    let (db, root) = setup("segments", json!({ "mode": "ok", "segments": { "Show - S01E03.mkv": intro } })).await;
    let host = host(&db, &root, fast());
    host.start_all().await;
    assert!(host.active().await[0].capabilities.contains(&Capability::Segments));
    let params = SegmentsParams {
        kind: ItemKind::Episode,
        lookup: Lookup { name: "Show - S01E03".into(), path: Some("Show - S01E03.mkv".into()), ..Default::default() },
        runtime_ticks: Some(1_800_000_000),
        chapters: vec![],
    };
    let segs = host.get_segments(ID, params.clone()).await.unwrap();
    assert_eq!(segs, [SegmentInfo { segment_type: SegmentType::Intro, start_ticks: 200_000_000, end_ticks: 500_000_000 }]);
    let other = SegmentsParams { lookup: Lookup { path: Some("Other.mkv".into()), ..Default::default() }, ..params };
    assert!(host.get_segments(ID, other).await.unwrap().is_empty());
    host.shutdown_all().await;
}

#[tokio::test]
async fn segments_pause_after_three_failures_in_a_row() {
    let (db, root) = setup("segments-breaker", json!({ "mode": "ok", "segmentsFail": true })).await;
    let timings = Timings { segments_pause: Duration::from_millis(400), ..fast() };
    let host = host(&db, &root, timings);
    host.start_all().await;
    let params = SegmentsParams { kind: ItemKind::Movie, lookup: Lookup::default(), runtime_ticks: None, chapters: vec![] };
    for _ in 0..3 {
        let err = host.get_segments(ID, params.clone()).await.unwrap_err();
        assert!(matches!(err, HostError::Plugin(_)), "{err:?}");
    }
    // Paused: answered at once, without asking the plugin.
    let err = host.get_segments(ID, params.clone()).await.unwrap_err();
    assert!(matches!(err, HostError::Unavailable(_)), "{err:?}");
    // After the pause one call goes through again.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let err = host.get_segments(ID, params.clone()).await.unwrap_err();
    assert!(matches!(err, HostError::Plugin(_)), "{err:?}");
    host.shutdown_all().await;
}
