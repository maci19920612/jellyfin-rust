//! Starting a plugin in the sandbox.
//!
//! The server runs itself as `jf-server __plugin-launch <plugin-dir> <data-dir> <entry>`. That
//! fresh, single-threaded process restricts itself with [`jf_media::sandbox::apply`] (Landlock,
//! resource limits and `no_new_privs` on Linux; resource limits on macOS), clears its
//! environment and then `exec`s the plugin, which inherits every restriction.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use jf_media::sandbox::SandboxPolicy;

/// The first argument that makes `jf-server` act as the plugin launcher.
pub const LAUNCH_ARG: &str = "__plugin-launch";

/// Exit code when the launcher could not start the plugin.
const LAUNCH_FAILED: i32 = 70;

/// What a plugin may use: read (and execute) its folder and the system's libraries, write its
/// data directory, connect out over TCP. Nothing under the media directory or the rest of
/// `appData`.
pub fn plugin_sandbox_policy(plugin_dir: &Path, data_dir: &Path) -> SandboxPolicy {
    SandboxPolicy {
        read_paths: vec![plugin_dir.to_path_buf()],
        write_paths: vec![data_dir.to_path_buf()],
        cpu_secs: None,
        network_client: true,
        exec: true,
        ..Default::default()
    }
}

/// The command that starts the plugin `entry` in `plugin_dir` through `server_exe`'s launcher,
/// with piped stdio, killed when dropped.
pub fn launch_command(
    server_exe: &Path,
    plugin_dir: &Path,
    data_dir: &Path,
    entry: &Path,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(server_exe);
    cmd.arg(LAUNCH_ARG)
        .arg(plugin_dir)
        .arg(data_dir)
        .arg(entry)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

/// `jf-server __plugin-launch …`: the arguments after [`LAUNCH_ARG`].
pub fn launch_main() -> i32 {
    launch_main_from(std::env::args_os().skip(2))
}

/// Restricts this process and replaces it with the plugin. `args` are the plugin folder, its
/// data directory and its entry. Returns only on failure.
pub fn launch_main_from(args: impl Iterator<Item = OsString>) -> i32 {
    let args: Vec<PathBuf> = args.map(PathBuf::from).collect();
    let [plugin_dir, data_dir, entry] = args.as_slice() else {
        eprintln!("usage: {LAUNCH_ARG} <plugin-dir> <data-dir> <entry>");
        return LAUNCH_FAILED;
    };
    if let Err(e) = std::fs::create_dir_all(data_dir) {
        eprintln!("cannot create the plugin data directory {}: {e}", data_dir.display());
        return LAUNCH_FAILED;
    }
    if let Err(e) = jf_media::sandbox::apply(&plugin_sandbox_policy(plugin_dir, data_dir)) {
        eprintln!("cannot sandbox the plugin: {e}");
        return LAUNCH_FAILED;
    }
    let mut cmd = std::process::Command::new(entry);
    cmd.current_dir(plugin_dir).env_clear();
    for (key, value) in plugin_environment(data_dir) {
        cmd.env(key, value);
    }
    run(cmd, entry)
}

/// The plugin's environment: `PATH`, `LANG` and `TZ` from the server (with defaults), `HOME`
/// and `TMPDIR` set to the data directory, and `JF_PLUGIN_DATA_DIR`.
fn plugin_environment(data_dir: &Path) -> Vec<(&'static str, OsString)> {
    let mut env = vec![
        (
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into()),
        ),
        ("LANG", std::env::var_os("LANG").unwrap_or_else(|| "C.UTF-8".into())),
        ("HOME", data_dir.into()),
        ("TMPDIR", data_dir.into()),
        ("JF_PLUGIN_DATA_DIR", data_dir.into()),
    ];
    if let Some(tz) = std::env::var_os("TZ") {
        env.push(("TZ", tz));
    }
    env
}

#[cfg(unix)]
fn run(mut cmd: std::process::Command, entry: &Path) -> i32 {
    use std::os::unix::process::CommandExt;
    let e = cmd.exec();
    eprintln!("cannot start the plugin {}: {e}", entry.display());
    LAUNCH_FAILED
}

#[cfg(not(unix))]
fn run(mut cmd: std::process::Command, entry: &Path) -> i32 {
    match cmd.status() {
        Ok(status) => status.code().unwrap_or(LAUNCH_FAILED),
        Err(e) => {
            eprintln!("cannot start the plugin {}: {e}", entry.display());
            LAUNCH_FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn policy_grants_plugin_dir_and_data_dir_only() {
        let p = plugin_sandbox_policy(Path::new("/plugins/x"), Path::new("/data/plugin-data/x"));
        assert_eq!(p.read_paths, vec![Path::new("/plugins/x").to_path_buf()]);
        assert_eq!(p.write_paths, vec![Path::new("/data/plugin-data/x").to_path_buf()]);
        assert_eq!(p.cpu_secs, None);
        assert!(p.network_client);
        assert!(p.exec);
        assert!(p.device_paths.is_empty());
        assert!(!p.unlimited_address_space);
    }
}
