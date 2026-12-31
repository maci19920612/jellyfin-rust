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

/// Set to `1` when the plugin binaries are built before the tests run, as CI does.
const PREBUILT: &str = "JF_TEST_PLUGINS_PREBUILT";

/// Builds `bin` of `package` (once per test process) and returns the path of a copy of it. With
/// [`PREBUILT`] set it builds nothing and returns the binary in `target/debug`, which has to be there.
///
/// Test processes can run side by side (cargo-nextest), and a build of another one replaces
/// `target/debug/<bin>`, on macOS even when nothing changed. So a lock keeps the builds apart from
/// the copying, and the copy is moved into place in one step, so that it is always whole.
pub fn built_binary(package: &str, bin: &str) -> PathBuf {
    let key = format!("{package}/{bin}");
    let name = format!("{bin}{}", std::env::consts::EXE_SUFFIX);
    if std::env::var_os(PREBUILT).is_some_and(|v| v == "1") {
        let path = target_dir().join(&name);
        assert!(
            path.is_file(),
            "{PREBUILT} is set, but {} is missing: run `cargo build -p {package} --bin {bin}` first",
            path.display()
        );
        return path;
    }
    let copies = target_dir().join("test-bins");
    let copy = copies.join(&name);
    let mut built = BUILT.lock().unwrap();
    if !built.contains(&key) {
        std::fs::create_dir_all(&copies).unwrap();
        let lock = std::fs::File::create(copies.join(".lock")).unwrap();
        lock.lock().unwrap();
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = std::process::Command::new(cargo)
            .args(["build", "-p", package, "--bin", bin])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .expect("run cargo build");
        assert!(status.success(), "building {key} failed");
        let new = copies.join(format!("{name}.{}", std::process::id()));
        std::fs::copy(target_dir().join(&name), &new).unwrap();
        std::fs::rename(&new, &copy).unwrap();
        built.push(key);
    }
    copy
}

/// The host tests' plugin (see `src/bin/jf-test-plugin.rs`).
pub fn test_plugin_path() -> PathBuf {
    built_binary("jf-plugins", "jf-test-plugin")
}

/// An example plugin's binary.
pub fn example_plugin_path(package: &str, bin: &str) -> PathBuf {
    built_binary(package, bin)
}
