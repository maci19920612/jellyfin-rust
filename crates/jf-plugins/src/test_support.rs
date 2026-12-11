//! Helpers for other crates' tests: building and locating the test and example plugins.

use std::path::PathBuf;
use std::sync::Mutex;

static BUILT: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The workspace's debug target directory.
fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"))
        .join("debug")
}

/// Builds `bin` of `package` (once per test process) and returns its path.
pub fn built_binary(package: &str, bin: &str) -> PathBuf {
    let key = format!("{package}/{bin}");
    let mut built = BUILT.lock().unwrap();
    if !built.contains(&key) {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = std::process::Command::new(cargo)
            .args(["build", "-p", package, "--bin", bin])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .expect("run cargo build");
        assert!(status.success(), "building {key} failed");
        built.push(key);
    }
    target_dir().join(format!("{bin}{}", std::env::consts::EXE_SUFFIX))
}

/// The host tests' plugin (see `src/bin/jf-test-plugin.rs`).
pub fn test_plugin_path() -> PathBuf {
    built_binary("jf-plugins", "jf-test-plugin")
}

/// An example plugin's binary.
pub fn example_plugin_path(package: &str, bin: &str) -> PathBuf {
    built_binary(package, bin)
}
