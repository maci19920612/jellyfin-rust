//! The server side of the worker protocol: starts a fresh worker process per job, sends it the
//! request and turns its output, exit status and log into the job's result.

use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, Notify};
use tracing::{debug, warn};

use super::{pos_line, WorkerRequest, WorkerResponse, WORKER_ARG};
use crate::limits::{ReleaseOnDrop, TranscodeSlot};

/// Largest answer a result job may send.
const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;
/// Longest worker log line forwarded; the rest of a longer line is dropped.
const MAX_LOG_LINE: usize = 4096;
/// Read size for an fMP4 worker's stdout: the in-process stream's write buffer size, so chunks
/// are no larger than in-process ones.
const FMP4_CHUNK: usize = 64 * 1024;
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
/// stderr goes to tracing at debug. It is killed if its `Child` is dropped.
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
    let (input, _) = request.paths();
    debug!(job, pid = child.id(), input = %input.display(), "started media worker");
    // A worker that dies before reading the request shows that in its exit status.
    let _ = stdin.write_all(&line).await;
    Ok(Started {
        child,
        stdin,
        stdout,
    })
}

/// Forwards a worker's stderr to tracing at debug, line by line, until the worker exits.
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

fn log_line(job: &'static str, line: &[u8]) {
    debug!(job, "media worker: {}", String::from_utf8_lossy(line));
}

fn log_abnormal_exit(job: &'static str, status: ExitStatus) {
    warn!(job, %status, "media worker exited abnormally");
}

/// Runs a result job in a fresh worker and returns its answer. A worker that crashes, exits
/// with an error or runs past the job's timeout (and is killed) fails only this job.
pub(crate) async fn run_for_result<T: DeserializeOwned>(
    exe: &Path,
    request: WorkerRequest,
) -> Result<T, String> {
    let job = request.kind();
    let limit = request.timeout().unwrap_or(Duration::from_secs(120));
    let Started {
        mut child,
        stdin,
        mut stdout,
    } = start(exe, &request).await.map_err(|e| {
        warn!(job, error = %e, "could not start media worker");
        format!("could not start media worker: {e}")
    })?;
    drop(stdin);

    let finished = tokio::time::timeout(limit, async {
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
    } = job;
    let mut stdin = Some(stdin);
    let mut sent = 0;
    let mut sink = [0u8; 512];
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
            // An HLS worker writes nothing here: end of output means it is exiting.
            read = stdout.read(&mut sink) => {
                if matches!(read, Ok(0) | Err(_)) {
                    break;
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
}
