//! One plugin process: starting it, forwarding its stderr, and stopping it gracefully.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jf_plugin_sdk::client::RpcClient;
use jf_plugin_sdk::{methods, LogParams, ProgressParams};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, ChildStderr};
use tracing::{debug, error, info, warn};

use crate::launch::launch_command;

/// Lines of stderr kept per plugin for the dashboard.
pub const STDERR_TAIL_LINES: usize = 20;
/// Longest stderr line forwarded, in bytes.
pub const STDERR_LINE_MAX: usize = 4096;
/// Most stderr lines forwarded to the server log per second.
pub const STDERR_LINES_PER_SEC: usize = 100;

pub(crate) type ProgressFn = Arc<dyn Fn(f64) + Send + Sync>;
pub(crate) type ProgressMap = Arc<Mutex<HashMap<String, ProgressFn>>>;
pub(crate) type StderrTail = Arc<Mutex<VecDeque<String>>>;

/// How the server starts plugin processes.
#[derive(Debug, Clone)]
pub enum Launcher {
    /// Through `server_exe __plugin-launch`, which sandboxes the plugin.
    Sandboxed { server_exe: PathBuf },
    /// The entry itself, without a sandbox. For tests only.
    #[doc(hidden)]
    Direct,
}

/// A running plugin process and its connection.
pub(crate) struct PluginProcess {
    pub child: Child,
    pub client: RpcClient,
    pub reader: tokio::task::JoinHandle<()>,
    pub pid: Option<u32>,
}

impl PluginProcess {
    pub async fn spawn(
        launcher: &Launcher,
        name: &str,
        dir: &Path,
        entry: &Path,
        data_dir: &Path,
        progress: ProgressMap,
        tail: StderrTail,
    ) -> std::io::Result<PluginProcess> {
        std::fs::create_dir_all(data_dir)?;
        let mut cmd = match launcher {
            Launcher::Sandboxed { server_exe } => launch_command(server_exe, dir, data_dir, entry),
            Launcher::Direct => {
                let mut cmd = tokio::process::Command::new(entry);
                cmd.current_dir(dir)
                    .env("JF_PLUGIN_DATA_DIR", data_dir)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                cmd
            }
        };
        let mut child = cmd.spawn()?;
        let pid = child.id();
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(forward_stderr(stderr, name.to_owned(), tail));
        }
        let plugin_name = name.to_owned();
        let on_notification = Arc::new(move |method: String, params: Value| match method.as_str() {
            methods::PROGRESS => {
                if let Ok(p) = serde_json::from_value::<ProgressParams>(params) {
                    let handler = progress.lock().unwrap().get(&p.token).cloned();
                    if let Some(handler) = handler {
                        handler(p.percent);
                    }
                }
            }
            methods::LOG => {
                if let Ok(p) = serde_json::from_value::<LogParams>(params) {
                    let line = cut_line(&p.message);
                    match p.level.as_str() {
                        "error" => error!(target: "plugin", plugin = %plugin_name, "{line}"),
                        "warn" | "warning" => warn!(target: "plugin", plugin = %plugin_name, "{line}"),
                        "debug" | "trace" => debug!(target: "plugin", plugin = %plugin_name, "{line}"),
                        _ => info!(target: "plugin", plugin = %plugin_name, "{line}"),
                    }
                }
            }
            _ => {}
        });
        let (client, reader) = RpcClient::spawn(stdout, stdin, on_notification);
        Ok(PluginProcess { child, client, reader, pid })
    }

    /// Waits until the process exits or its connection ends, and says which.
    pub async fn wait_closed(&mut self) -> String {
        tokio::select! {
            status = self.child.wait() => match status {
                Ok(s) => format!("the plugin exited ({s})"),
                Err(e) => format!("the plugin could not be waited for: {e}"),
            },
            _ = &mut self.reader => "the plugin closed its output or sent something that is not a protocol message".to_owned(),
        }
    }

    /// `shutdown`, then `exit`; SIGTERM at `term_after`, SIGKILL at `kill_after`.
    pub async fn stop(mut self, term_after: Duration, kill_after: Duration) {
        let start = Instant::now();
        let _ = self
            .client
            .request::<Value>(methods::SHUTDOWN, Value::Null, Some(term_after))
            .await;
        let _ = self.client.notify(methods::EXIT, Value::Null).await;
        let left = term_after.saturating_sub(start.elapsed());
        if tokio::time::timeout(left, self.child.wait()).await.is_ok() {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            // SAFETY: sends SIGTERM to the plugin's own process.
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        }
        let left = kill_after.saturating_sub(start.elapsed());
        if tokio::time::timeout(left, self.child.wait()).await.is_ok() {
            return;
        }
        let _ = self.child.kill().await;
    }

    /// The exit status, if the process exits within `wait`.
    pub async fn exit_status(&mut self, wait: Duration) -> Option<std::process::ExitStatus> {
        tokio::time::timeout(wait, self.child.wait()).await.ok()?.ok()
    }

    /// Kills the process at once (after a crash or a broken connection).
    pub async fn kill(mut self) {
        let _ = self.child.kill().await;
    }
}

/// Forwards stderr lines to the server log (at most [`STDERR_LINES_PER_SEC`]) and keeps the
/// last [`STDERR_TAIL_LINES`].
async fn forward_stderr(stderr: ChildStderr, name: String, tail: StderrTail) {
    let mut reader = BufReader::new(stderr);
    let mut limiter = LineLimiter::new(STDERR_LINES_PER_SEC);
    while let Some(line) = read_capped_line(&mut reader).await {
        let line = String::from_utf8_lossy(&line);
        let line = cut_line(line.trim_end());
        {
            let mut tail = tail.lock().unwrap();
            if tail.len() == STDERR_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(line.to_owned());
        }
        let now = Instant::now();
        if limiter.allow(now) {
            let dropped = limiter.take_dropped();
            if dropped > 0 {
                warn!(target: "plugin", plugin = %name, "{dropped} stderr lines dropped (more than {STDERR_LINES_PER_SEC} a second)");
            }
            info!(target: "plugin", plugin = %name, "{line}");
        }
    }
}

/// The next line, at most [`STDERR_LINE_MAX`] bytes of it (the rest is skipped); `None` at EOF.
async fn read_capped_line<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut any = false;
    loop {
        let available = reader.fill_buf().await.ok()?;
        if available.is_empty() {
            return any.then_some(line);
        }
        any = true;
        let (chunk, done) = match available.iter().position(|&b| b == b'\n') {
            Some(i) => (&available[..i], i + 1),
            None => (available, 0),
        };
        let room = (STDERR_LINE_MAX + 4).saturating_sub(line.len());
        line.extend_from_slice(&chunk[..chunk.len().min(room)]);
        let used = if done > 0 { done } else { available.len() };
        reader.consume(used);
        if done > 0 {
            return Some(line);
        }
    }
}

/// `line`, cut to at most [`STDERR_LINE_MAX`] bytes on a character boundary.
pub fn cut_line(line: &str) -> &str {
    if line.len() <= STDERR_LINE_MAX {
        return line;
    }
    let mut end = STDERR_LINE_MAX;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

/// Allows at most `per_sec` events in each one-second window.
pub struct LineLimiter {
    per_sec: usize,
    window_start: Option<Instant>,
    count: usize,
    dropped: usize,
}

impl LineLimiter {
    pub fn new(per_sec: usize) -> Self {
        Self { per_sec, window_start: None, count: 0, dropped: 0 }
    }

    pub fn allow(&mut self, now: Instant) -> bool {
        let new_window = self
            .window_start
            .is_none_or(|start| now.duration_since(start) >= Duration::from_secs(1));
        if new_window {
            self.window_start = Some(now);
            self.count = 0;
        }
        if self.count < self.per_sec {
            self.count += 1;
            true
        } else {
            self.dropped += 1;
            false
        }
    }

    /// How many events were refused since the last call.
    pub fn take_dropped(&mut self) -> usize {
        std::mem::take(&mut self.dropped)
    }
}
