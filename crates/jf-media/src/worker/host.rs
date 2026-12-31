//! The server side of the worker protocol: starts a fresh worker process per job, sends it the
//! request and turns its output, exit status and log into the job's result.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{Notify, Semaphore, mpsc};
use tracing::{debug, error, warn};

use super::{WORKER_ARG, WorkerRequest, WorkerResponse, parse_segment_line, pos_line};
use crate::limits::{ReleaseOnDrop, TranscodeSlot};
use crate::transcode::RunProgress;

/// Largest answer a result job may send.
const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;
/// Longest worker log line forwarded; the rest of a longer line is dropped.
const MAX_LOG_LINE: usize = 4096;
/// Read size for an fMP4 worker's stdout: the in-process stream's write buffer size, so chunks
/// are no larger than in-process ones.
const FMP4_CHUNK: usize = 64 * 1024;
/// Longest line an HLS worker writes to its stdout; the rest of a longer one is dropped.
const MAX_SEGMENT_LINE: usize = 32;
/// How long a streaming worker may keep running after closing its stdout before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// A started worker that has been sent its request.
struct Started {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
}

/// Starts a worker for `request` and writes the request to it. The worker inherits the
/// environment (hardware encoders may need it) except the server's `JF_*` settings, and its
/// stderr goes to tracing (see [`forward_log`]). It is killed if its `Child` is dropped.
async fn start(exe: &Path, request: &WorkerRequest) -> io::Result<Started> {
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');

    let mut cmd = Command::new(exe);
    cmd.arg(WORKER_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (name, _) in std::env::vars_os() {
        let name_bytes = name.as_encoded_bytes();
        if name_bytes.starts_with(b"JF_") && !name_bytes.starts_with(b"JF_MEDIA_WORKER_") {
            cmd.env_remove(&name);
        }
    }
    let mut child = cmd.spawn()?;
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(io::Error::other("media worker started without its pipes"));
    };
    let job = request.kind();
    tokio::spawn(forward_log(stderr, job));
    let input = request.paths().0.map(|p| p.display().to_string());
    debug!(job, pid = child.id(), input = input.as_deref().unwrap_or(""), "started media worker");
    // A worker that dies before reading the request shows that in its exit status.
    let _ = stdin.write_all(&line).await;
    Ok(Started {
        child,
        stdin,
        stdout,
    })
}

/// Forwards a worker's stderr to tracing, line by line, until the worker exits. WARN and ERROR
/// lines of the worker's own log keep their level, except WARN lines repeated within a minute
/// (see [`log_line`]); anything else is logged at debug.
async fn forward_log(stderr: ChildStderr, job: &'static str) {
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        let (consumed, line_done) = match reader.fill_buf().await {
            Ok([]) | Err(_) => break,
            Ok(buf) => {
                let end = buf.iter().position(|&b| b == b'\n');
                let part = &buf[..end.unwrap_or(buf.len())];
                let room = MAX_LOG_LINE.saturating_sub(line.len());
                line.extend_from_slice(&part[..part.len().min(room)]);
                (end.map_or(buf.len(), |i| i + 1), end.is_some())
            }
        };
        reader.consume(consumed);
        if line_done {
            log_line(job, &line);
            line.clear();
        }
    }
    if !line.is_empty() {
        log_line(job, &line);
    }
}

/// The level of a worker's log line. The worker logs with `tracing_subscriber::fmt` without
/// colours or timestamps (see `init_logging`), so a line starts with its level: ` WARN
/// jf_media::sandbox: message`. Other lines, such as libav's own output, count as debug.
#[derive(Debug, PartialEq, Eq)]
enum LineLevel {
    Warn,
    Error,
    Debug,
}

fn line_level(line: &str) -> LineLevel {
    match line.trim_start().split_once(' ') {
        Some(("WARN", _)) => LineLevel::Warn,
        Some(("ERROR", _)) => LineLevel::Error,
        _ => LineLevel::Debug,
    }
}

/// How long a worker's WARN line is logged at debug after it was logged at WARN. Each job has
/// a worker of its own, so a lasting condition, such as Landlock not working on a filesystem,
/// is reported by every worker.
const WARN_REPEAT_INTERVAL: Duration = Duration::from_secs(60);
/// Most WARN lines remembered for that.
const MAX_RECENT_WARNINGS: usize = 256;

/// When each recent worker WARN line was last logged at WARN.
#[derive(Default)]
struct RecentWarnings(HashMap<String, Instant>);

impl RecentWarnings {
    /// Whether `line` is to be logged at WARN at `now`: not if it was within the last
    /// [`WARN_REPEAT_INTERVAL`].
    fn first_in_a_while(&mut self, line: &str, now: Instant) -> bool {
        let recent = |logged: &Instant| now.duration_since(*logged) < WARN_REPEAT_INTERVAL;
        if self.0.get(line).is_some_and(recent) {
            return false;
        }
        if self.0.len() >= MAX_RECENT_WARNINGS {
            self.0.retain(|_, logged| recent(logged));
            if self.0.len() >= MAX_RECENT_WARNINGS {
                self.0.clear();
            }
        }
        self.0.insert(line.to_string(), now);
        true
    }
}

/// Whether a worker's WARN `line` is to be logged at WARN now, see [`RecentWarnings`].
fn first_warning_in_a_while(line: &str) -> bool {
    static RECENT: OnceLock<Mutex<RecentWarnings>> = OnceLock::new();
    RECENT
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .first_in_a_while(line, Instant::now())
}

/// Logs a line of a worker's log. A WARN line that was logged at WARN within the last
/// [`WARN_REPEAT_INTERVAL`] is logged at debug.
fn log_line(job: &'static str, line: &[u8]) {
    let line = String::from_utf8_lossy(line);
    match line_level(&line) {
        LineLevel::Warn if first_warning_in_a_while(&line) => warn!(job, "media worker: {line}"),
        LineLevel::Error => error!(job, "media worker: {line}"),
        LineLevel::Warn | LineLevel::Debug => debug!(job, "media worker: {line}"),
    }
}

fn log_abnormal_exit(job: &'static str, status: ExitStatus) {
    warn!(job, %status, "media worker exited abnormally");
}

/// The slots for result jobs' workers: one per CPU, at least two. A job waits for one before
/// its worker starts, so requests cannot start an unbounded number of workers.
fn result_job_slots() -> &'static Semaphore {
    static SLOTS: OnceLock<Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| {
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        Semaphore::new(cpus.max(2))
    })
}

/// Runs a result job in a fresh worker, once one of the [`result_job_slots`] is free, and
/// returns its answer. A worker that crashes, exits with an error or runs past the job's
/// timeout (and is killed) fails only this job.
pub(crate) async fn run_for_result<T: DeserializeOwned>(
    exe: &Path,
    request: WorkerRequest,
) -> Result<T, String> {
    let limit = request.timeout().unwrap_or(Duration::from_secs(120));
    run_in_slot(exe, request, result_job_slots(), limit).await
}

/// [`run_for_result`] with a slot of `slots`. `limit` covers the wait for the slot as well.
pub(crate) async fn run_in_slot<T: DeserializeOwned>(
    exe: &Path,
    request: WorkerRequest,
    slots: &Semaphore,
    limit: Duration,
) -> Result<T, String> {
    let job = request.kind();
    let deadline = tokio::time::Instant::now() + limit;
    let Ok(Ok(_slot)) = tokio::time::timeout_at(deadline, slots.acquire()).await else {
        warn!(
            job,
            timeout_secs = limit.as_secs(),
            "no media worker slot came free in time, job not run"
        );
        return Err("too many media jobs at once".to_string());
    };
    let Started {
        mut child,
        stdin,
        mut stdout,
    } = start(exe, &request).await.map_err(|e| {
        warn!(job, error = %e, "could not start media worker");
        format!("could not start media worker: {e}")
    })?;
    drop(stdin);

    let finished = tokio::time::timeout_at(deadline, async {
        let mut out = Vec::new();
        (&mut stdout)
            .take(MAX_RESPONSE_BYTES)
            .read_to_end(&mut out)
            .await?;
        if out.len() as u64 >= MAX_RESPONSE_BYTES {
            child.start_kill()?;
        }
        let status = child.wait().await?;
        Ok::<_, io::Error>((status, out))
    })
    .await;
    let (status, out) = match finished {
        Ok(Ok(done)) => done,
        Ok(Err(e)) => {
            let _ = child.kill().await;
            return Err(format!("media worker failed: {e}"));
        }
        Err(_) => {
            let _ = child.kill().await;
            warn!(
                job,
                timeout_secs = limit.as_secs(),
                "media worker timed out and was killed"
            );
            return Err("media worker timed out".to_string());
        }
    };
    if !status.success() {
        log_abnormal_exit(job, status);
        return Err(format!("media worker exited abnormally: {status}"));
    }
    match serde_json::from_slice::<WorkerResponse<T>>(&out) {
        Ok(WorkerResponse::Ok(value)) => Ok(value),
        Ok(WorkerResponse::Err(e)) => Err(e),
        Err(e) => {
            warn!(job, error = %e, "media worker sent an invalid answer");
            Err(format!("invalid answer from media worker: {e}"))
        }
    }
}

/// Starts an fMP4 stream in a fresh worker. Its output arrives on the returned receiver;
/// `slot` is held until the worker has exited. Dropping the receiver kills the worker.
pub(crate) async fn spawn_fmp4(
    exe: &Path,
    request: WorkerRequest,
    slot: TranscodeSlot,
) -> io::Result<mpsc::Receiver<Result<Bytes, io::Error>>> {
    let Started {
        child,
        stdin,
        stdout,
    } = start(exe, &request).await?;
    drop(stdin);
    let (tx, rx) = mpsc::channel(32);
    tokio::spawn(forward_fmp4(child, stdout, tx, slot));
    Ok(rx)
}

async fn forward_fmp4(
    mut child: Child,
    mut stdout: ChildStdout,
    tx: mpsc::Sender<Result<Bytes, io::Error>>,
    _slot: TranscodeSlot,
) {
    let mut buf = vec![0u8; FMP4_CHUNK];
    let read_error = loop {
        tokio::select! {
            () = tx.closed() => {
                debug!("fMP4 stream closed, stopping its media worker");
                let _ = child.kill().await;
                return;
            }
            read = stdout.read(&mut buf) => match read {
                Ok(0) => break None,
                Ok(n) => {
                    if tx.send(Ok(Bytes::copy_from_slice(&buf[..n]))).await.is_err() {
                        debug!("fMP4 stream closed, stopping its media worker");
                        let _ = child.kill().await;
                        return;
                    }
                }
                Err(e) => break Some(e),
            },
        }
    };
    if let Some(e) = read_error {
        let _ = child.kill().await;
        let _ = tx.send(Err(e)).await;
        return;
    }
    // End of output means the worker is exiting; one that closed its stdout but kept running
    // is killed after a grace period.
    let status = match tokio::time::timeout(EXIT_GRACE, child.wait()).await {
        Ok(status) => status,
        Err(_) => {
            let _ = child.kill().await;
            child.wait().await
        }
    };
    let error = match status {
        Ok(status) if status.success() => return,
        Ok(status) => {
            log_abnormal_exit("fmp4", status);
            io::Error::other(format!("media worker exited abnormally: {status}"))
        }
        Err(e) => e,
    };
    let _ = tx.send(Err(error)).await;
}

/// A worker shared by the task that supervises it and the HLS session that owns it. The
/// session kills it the moment the session goes; the supervising task reaps it.
#[derive(Clone)]
pub(crate) struct WorkerProcess(Arc<Mutex<Child>>);

impl WorkerProcess {
    fn child(&self) -> MutexGuard<'_, Child> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends the worker SIGKILL (no-op once it has been reaped).
    pub(crate) fn kill(&self) {
        let _ = self.child().start_kill();
    }

    /// Waits for a worker whose stdout has closed, i.e. one that is exiting, and reaps it.
    async fn wait(&self) -> io::Result<ExitStatus> {
        const POLL: Duration = Duration::from_millis(10);
        let mut waited = Duration::ZERO;
        loop {
            if let Some(status) = self.child().try_wait()? {
                return Ok(status);
            }
            if waited >= EXIT_GRACE {
                // It closed its stdout but kept running.
                self.kill();
            }
            tokio::time::sleep(POLL).await;
            waited += POLL;
        }
    }
}

/// The state of an HLS session that its worker job reports to.
pub(crate) struct HlsJob {
    pub(crate) session: String,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) failed: Arc<AtomicBool>,
    pub(crate) client_segment: Arc<AtomicU64>,
    /// Woken when `client_segment` may have moved.
    pub(crate) segment_requested: Arc<Notify>,
    pub(crate) slot: ReleaseOnDrop,
    /// Told what the job has finished, if it makes a part of a whole item's stream.
    pub(crate) progress: Option<Arc<RunProgress>>,
}

/// Starts an HLS job in a fresh worker. A task forwards the client position to it and, once it
/// exits, frees the slot and marks the job failed unless it finished or was stopped.
pub(crate) async fn spawn_hls(
    exe: &Path,
    request: WorkerRequest,
    job: HlsJob,
) -> io::Result<WorkerProcess> {
    let Started {
        child,
        stdin,
        stdout,
    } = start(exe, &request).await?;
    let process = WorkerProcess(Arc::new(Mutex::new(child)));
    tokio::spawn(supervise_hls(process.clone(), stdin, stdout, job));
    Ok(process)
}

async fn supervise_hls(
    process: WorkerProcess,
    stdin: ChildStdin,
    mut stdout: ChildStdout,
    job: HlsJob,
) {
    let HlsJob {
        session,
        cancel,
        failed,
        client_segment,
        segment_requested,
        slot,
        progress,
    } = job;
    let mut stdin = Some(stdin);
    let mut sent = 0;
    let mut output = [0u8; 512];
    let mut line = Vec::new();
    loop {
        tokio::select! {
            () = segment_requested.notified() => {
                let segment = client_segment.load(Ordering::SeqCst);
                if segment > sent
                    && let Some(input) = stdin.as_mut()
                {
                    if input.write_all(pos_line(segment).as_bytes()).await.is_ok() {
                        sent = segment;
                    } else {
                        stdin = None;
                    }
                }
            }
            // Which segments are finished. End of output means the worker is exiting.
            read = stdout.read(&mut output) => match read {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for &byte in &output[..n] {
                        if byte == b'\n' {
                            let finished = std::str::from_utf8(&line).ok().and_then(parse_segment_line);
                            if let (Some(progress), Some(segment)) = (&progress, finished) {
                                progress.finished(segment);
                            }
                            line.clear();
                        } else if line.len() < MAX_SEGMENT_LINE {
                            line.push(byte);
                        }
                    }
                }
            }
        }
    }
    drop(stdin);
    let status = process.wait().await;
    drop(slot);
    match status {
        Ok(status) if status.success() => debug!(session, "HLS media worker finished"),
        _ if cancel.load(Ordering::SeqCst) => debug!(session, "HLS media worker stopped"),
        Ok(status) => {
            warn!(job = "hls", session, %status, "media worker exited abnormally");
            failed.store(true, Ordering::SeqCst);
        }
        Err(e) => {
            warn!(session, error = %e, "could not reap HLS media worker");
            failed.store(true, Ordering::SeqCst);
        }
    }
    if let Some(progress) = progress {
        progress.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_log_lines_keep_their_warn_and_error_level() {
        let level = line_level;
        assert_eq!(
            level(" WARN jf_media::sandbox: Landlock off"),
            LineLevel::Warn
        );
        assert_eq!(level("WARN x: y"), LineLevel::Warn);
        assert_eq!(
            level("ERROR jf_media::worker: could not sandbox the media worker"),
            LineLevel::Error
        );
        assert_eq!(level(" INFO jf_media: started"), LineLevel::Debug);
        assert_eq!(level("DEBUG jf_media: started"), LineLevel::Debug);
        // Not a log line of the worker.
        assert_eq!(level("WARNING: libav said so"), LineLevel::Debug);
        assert_eq!(level("[h264 @ 0x1] WARN something"), LineLevel::Debug);
        assert_eq!(level("WARN"), LineLevel::Debug);
        assert_eq!(level(""), LineLevel::Debug);
        assert_eq!(level("\u{1b}[33m WARN\u{1b}[0m coloured"), LineLevel::Debug);
    }

    #[test]
    fn repeated_worker_warnings_reach_warn_once_a_minute() {
        let mut logged = RecentWarnings::default();
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let landlock = " WARN jf_media::sandbox::linux: Landlock rules do not work here";
        assert!(logged.first_in_a_while(landlock, at(0)));
        assert!(!logged.first_in_a_while(landlock, at(59)));
        assert!(logged.first_in_a_while(" WARN jf_media::input: something else", at(59)));
        assert!(logged.first_in_a_while(landlock, at(60)));
        assert!(!logged.first_in_a_while(landlock, at(61)));
        for i in 0..3 * MAX_RECENT_WARNINGS {
            logged.first_in_a_while(&format!(" WARN x: {i}"), at(62));
        }
        assert!(logged.0.len() <= MAX_RECENT_WARNINGS);
    }

    /// A log writer that keeps what it is given.
    #[derive(Clone, Default)]
    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_repeated_worker_warning_is_logged_at_debug() {
        let logs = LogBuffer::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        let line = format!(" WARN jf_media::sandbox: test warning {}", uuid::Uuid::new_v4());
        tracing::subscriber::with_default(subscriber, || {
            log_line("probe", line.as_bytes());
            log_line("probe", line.as_bytes());
        });
        let text = String::from_utf8_lossy(&logs.0.lock().unwrap()).to_string();
        let levels: Vec<&str> = text
            .lines()
            .filter(|l| l.contains(&line))
            .filter_map(|l| l.split_whitespace().next())
            .collect();
        assert_eq!(levels, ["WARN", "DEBUG"], "{text}");
    }

    /// A stand-in worker in a directory of its own. It answers `{"ok": n}`, `n` being how many
    /// stand-ins ran at once, and leaves a `started.<pid>` file behind.
    #[cfg(unix)]
    fn stand_in_worker() -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("jf-host-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("worker.sh");
        let script = r#"#!/bin/sh
[ "$1" = __media-worker ] || exit 0
read -r request
dir=$(dirname "$0")
touch "$dir/started.$$" "$dir/running.$$"
sleep 0.2
running=$(ls "$dir" | grep -c '^running\.')
rm "$dir/running.$$"
echo "{\"ok\":$running}"
"#;
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Linux refuses to run a file that a process holds open for writing (ETXTBSY), as a
        // child that another test thread forks meanwhile can for a moment. Once a run works,
        // nothing can hold it open for writing any more.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while let Err(e) = std::process::Command::new(&exe).status() {
            assert!(std::time::Instant::now() < deadline, "cannot run the stand-in: {e}");
            std::thread::sleep(Duration::from_millis(10));
        }
        exe
    }

    #[cfg(unix)]
    fn probe(exe: &Path) -> WorkerRequest {
        WorkerRequest::Probe {
            path: exe.with_file_name("clip.mkv"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn result_jobs_wait_for_a_free_worker_slot() {
        let exe = stand_in_worker();
        let slots = Semaphore::new(2);
        let limit = Duration::from_secs(30);
        let run = || run_in_slot::<u64>(&exe, probe(&exe), &slots, limit);
        let answers = tokio::join!(run(), run(), run(), run(), run());
        for running in [answers.0, answers.1, answers.2, answers.3, answers.4] {
            let running = running.expect("the job should run");
            assert!((1..=2).contains(&running), "{running} workers ran at once");
        }
        let _ = std::fs::remove_dir_all(exe.parent().unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn waiting_for_a_worker_slot_counts_against_the_job_timeout() {
        let exe = stand_in_worker();
        let slots = Semaphore::new(1);
        let _busy = slots.acquire().await.unwrap();
        let started = std::time::Instant::now();
        let res = run_in_slot::<u64>(&exe, probe(&exe), &slots, Duration::from_millis(200)).await;
        assert!(res.is_err(), "got {res:?}");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        let workers_started = std::fs::read_dir(exe.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("started."))
            .count();
        assert_eq!(workers_started, 0);
        let _ = std::fs::remove_dir_all(exe.parent().unwrap());
    }
}
