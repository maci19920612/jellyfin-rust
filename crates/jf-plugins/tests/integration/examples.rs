//! The example plugins in `plugins/example-*` answer through the real host.

use std::path::{Path, PathBuf};

use jf_plugin_sdk::*;
use jf_plugins::host::{Launcher, PluginHost};
use serde_json::json;

fn examples_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn temp_dir(name: &str) -> PathBuf {
    // The clock can repeat between parallel tests, so a counter keeps names apart.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "jf-examples-{name}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

/// Copies the example's folder (its plugin.json and data files) into `root/plugins/<name>`,
/// plus `binary` when given, installs it in a fresh database and starts it.
async fn start_example(
    example: &str,
    binary: Option<PathBuf>,
    launcher: Launcher,
) -> (PluginHost, String, PathBuf) {
    let root = temp_dir(example);
    let dir = root.join("plugins").join(example);
    std::fs::create_dir_all(&dir).unwrap();
    for entry in std::fs::read_dir(examples_root().join(example)).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            std::fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
        }
    }
    if let Some(bin) = binary {
        std::fs::copy(&bin, dir.join(bin.file_name().unwrap())).unwrap();
    }
    let db = jf_db::connect_in_memory().await.unwrap();
    let found = jf_plugins::discover(None, &root.join("plugins"));
    assert_eq!(found.len(), 1);
    assert!(found[0].problems.is_empty(), "{:?}", found[0].problems);
    jf_plugins::sync_registry(&db, &found).await.unwrap();
    let id = found[0].manifest.id.clone();
    db.set_plugin_config(&id, &json!({ "greeting": "Hello from the test" }).to_string())
        .await
        .unwrap();
    let host = PluginHost::new(
        db,
        launcher,
        root.join("plugin-data"),
        ServerInfo { name: "test".into(), version: "0".into() },
        "en".into(),
        "US".into(),
    );
    host.start(&id).await.unwrap();
    (host, id, root)
}

async fn assert_answers(host: &PluginHost, id: &str) {
    let params = GetParams {
        kind: ItemKind::Movie,
        lookup: Lookup { name: "Example Movie".into(), ..Default::default() },
        language: "en".into(),
    };
    let item = host.get_metadata(id, params).await.unwrap().expect("the example knows this movie");
    assert!(item.overview.as_deref().unwrap_or("").contains("Hello from the test"), "{item:?}");
    assert_eq!(item.production_year, Some(2008));

    let unknown = GetParams {
        kind: ItemKind::Movie,
        lookup: Lookup { name: "Not In The File".into(), ..Default::default() },
        language: "en".into(),
    };
    assert_eq!(host.get_metadata(id, unknown).await.unwrap(), None);
    let active = host.active().await;
    assert_eq!(active.len(), 1);
    assert!(active[0].capabilities.contains(&Capability::Metadata));
}

#[tokio::test]
async fn rust_example_answers_through_the_host() {
    let bin = jf_plugins::test_support::example_plugin_path("jf-plugin-example", "jf-plugin-example");
    let (host, id, root) = start_example("example-rust", Some(bin), Launcher::Direct).await;
    assert_answers(&host, &id).await;
    host.shutdown_all().await;
    let _ = std::fs::remove_dir_all(root);
}

fn has_python() -> bool {
    let found = std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !found {
        eprintln!("skipped: python3 is not on PATH");
    }
    found
}

/// Launches through `__plugin-launch`, as the server does (Landlock on Linux).
fn sandboxed() -> Launcher {
    Launcher::Sandboxed { server_exe: env!("CARGO_BIN_EXE_jf-plugin-launch-test").into() }
}

#[tokio::test]
async fn rust_example_answers_in_the_sandbox() {
    let bin = jf_plugins::test_support::example_plugin_path("jf-plugin-example", "jf-plugin-example");
    let (host, id, root) = start_example("example-rust", Some(bin), sandboxed()).await;
    assert_answers(&host, &id).await;
    host.shutdown_all().await;
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn python_example_answers_in_the_sandbox() {
    if !has_python() {
        return;
    }
    let (host, id, root) = start_example("example-python", None, sandboxed()).await;
    assert_answers(&host, &id).await;
    host.shutdown_all().await;
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn python_example_answers_through_the_host() {
    if !has_python() {
        return;
    }
    let (host, id, root) = start_example("example-python", None, Launcher::Direct).await;
    assert_answers(&host, &id).await;
    host.shutdown_all().await;
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn segments_example_answers_in_the_sandbox() {
    let bin = jf_plugins::test_support::example_plugin_path("jf-plugin-example-segments", "jf-plugin-example-segments");
    let (host, id, root) = start_example("example-segments", Some(bin), sandboxed()).await;
    let active = host.active().await;
    assert_eq!(active[0].capabilities, [Capability::Segments]);
    let episode = SegmentsParams {
        kind: ItemKind::Episode,
        lookup: Lookup {
            name: "Show - S01E03".into(),
            index_number: Some(3),
            parent_index_number: Some(1),
            series: Some(SeriesRef { name: "Show".into(), ..Default::default() }),
            ..Default::default()
        },
        runtime_ticks: Some(1_800_000_000),
        chapters: vec![],
    };
    let segs = host.get_segments(&id, episode).await.unwrap();
    assert_eq!(segs, [SegmentInfo::from_seconds(SegmentType::Intro, 20.0, 50.0)]);
    let movie = SegmentsParams {
        kind: ItemKind::Movie,
        lookup: Lookup { name: "Not In The File".into(), ..Default::default() },
        runtime_ticks: None,
        chapters: vec![],
    };
    assert!(host.get_segments(&id, movie).await.unwrap().is_empty());
    host.shutdown_all().await;
    let _ = std::fs::remove_dir_all(root);
}
