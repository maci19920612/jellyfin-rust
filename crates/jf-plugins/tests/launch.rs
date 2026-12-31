//! Starting plugins through the launcher: environment and (on Linux) the filesystem sandbox.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use jf_plugin_sdk::client::RpcClient;
use jf_plugin_sdk::{methods, InitializeParams, InitializeResult};
use serde_json::json;

fn temp_dir(name: &str) -> PathBuf {
    // The clock can repeat between parallel tests, so a counter keeps names apart.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "jf-launch-{name}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

/// A plugin folder holding a copy of the test plugin.
fn plugin_dir(root: &Path) -> (PathBuf, PathBuf) {
    let dir = root.join("plugin");
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("jf-test-plugin");
    std::fs::copy(jf_plugins::test_support::test_plugin_path(), &entry).unwrap();
    (dir, entry)
}

async fn initialize(dir: &Path, data: &Path, entry: &Path, settings: serde_json::Value) -> InitializeResult {
    let mut cmd = jf_plugins::launch::launch_command(
        Path::new(env!("CARGO_BIN_EXE_jf-plugin-launch-test")),
        dir,
        data,
        entry,
    );
    let mut child = cmd.spawn().unwrap();
    let (client, _) = RpcClient::spawn(
        child.stdout.take().unwrap(),
        child.stdin.take().unwrap(),
        Arc::new(|_, _| {}),
    );
    let params = InitializeParams { settings, ..Default::default() };
    let r = client
        .request(methods::INITIALIZE, params, Some(Duration::from_secs(10)))
        .await
        .unwrap();
    let _ = child.kill().await;
    r
}

#[tokio::test]
async fn launcher_passes_only_the_allowed_environment() {
    let root = temp_dir("env");
    let (dir, entry) = plugin_dir(&root);
    let data = root.join("data");
    // SAFETY: tests in this binary do not read this variable concurrently.
    unsafe { std::env::set_var("JF_TEST_SECRET_X", "1") };
    let r = initialize(&dir, &data, &entry, json!({"mode": "env"})).await;
    let keys: Vec<&str> = r.message.as_deref().unwrap().split(',').collect();
    assert!(!keys.contains(&"JF_TEST_SECRET_X"), "{keys:?}");
    for k in ["HOME", "JF_PLUGIN_DATA_DIR", "PATH", "TMPDIR"] {
        assert!(keys.contains(&k), "{k} missing from {keys:?}");
    }
    for k in &keys {
        assert!(["HOME", "JF_PLUGIN_DATA_DIR", "LANG", "PATH", "TMPDIR", "TZ"].contains(k), "unexpected {k}");
    }
    assert!(data.is_dir(), "the launcher creates the data directory");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn plugin_cannot_read_outside_its_folders() {
    let root = temp_dir("fs");
    let (dir, entry) = plugin_dir(&root);
    let data = root.join("data");
    let outside = root.join("secret.txt");
    std::fs::write(&outside, "secret").unwrap();
    let policy = jf_plugins::launch::plugin_sandbox_policy(&dir, &data);
    if !jf_media::sandbox::landlock_would_enforce(&policy) {
        eprintln!("skipped: Landlock does not restrict files in {}", root.display());
        return;
    }
    let r = initialize(&dir, &data, &entry, json!({"mode": "probe-fs", "probeRead": outside})).await;
    assert_eq!(r.message.as_deref(), Some("read=false write=true"));
}
