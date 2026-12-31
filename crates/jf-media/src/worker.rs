//! Runs libav decoding in a separate worker process, a fresh one per job, so a crash or exploit
//! in a demuxer or decoder hits that process instead of the server, which holds the database,
//! the sessions and the API keys.
//!
//! Protocol: the host starts the worker (`jf-server __media-worker`, or `jf-media-worker` in
//! tests) and writes one JSON [`WorkerRequest`] line to its stdin.
//! - Result requests answer with one JSON line on stdout, `{"ok": <value>}` or
//!   `{"err": "<message>"}`, and nothing else.
//! - `Fmp4` writes the raw fMP4 stream to stdout.
//! - `Hls` writes its playlist and segments into `out_dir` and exits 0, or 1 when the transcode
//!   fails. While it runs, the host sends `pos <n>` lines with the highest segment the client
//!   has requested, which the job is paced to. End of input stops the job. A job with `whole`
//!   writes segments only, and a `seg <n>` line to stdout for each one it has finished.
//!
//! Before it runs the job, the worker restricts itself to [`WorkerRequest::sandbox_policy`] with
//! [`crate::sandbox::apply`], and refuses the job if that fails.
//!
//! The worker logs to stderr, which the host forwards to tracing: the worker's WARN and ERROR
//! lines at their own level, everything else at debug. A job is cancelled by killing its
//! worker. When [`worker_executable`] is `None`, jobs run in-process instead.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tracing::error;

use crate::sandbox::SandboxPolicy;
use crate::hwaccel::HwAccel;
use crate::transcode::{HlsPacer, HlsParams, WholeJob};

mod host;

pub(crate) use host::{run_for_result, run_in_slot, spawn_fmp4, spawn_hls, HlsJob, WorkerProcess};

/// First argument that makes the server binary run as a media worker.
pub const WORKER_ARG: &str = "__media-worker";

/// A job for a worker process, sent as one JSON line on its stdin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "job", rename_all = "snake_case")]
pub enum WorkerRequest {
    Probe {
        path: PathBuf,
    },
    Keyframes {
        path: PathBuf,
    },
    Thumbnail {
        media: PathBuf,
        out: PathBuf,
    },
    ResizeImage {
        src: PathBuf,
        dst: PathBuf,
        max_width: Option<u32>,
        max_height: Option<u32>,
        quality: Option<u8>,
    },
    /// What the container lists of its keyframes, if an HLS stream with `params` copies the video
    /// (see [`crate::transcode::KeyframeIndex`]).
    KeyframeIndex {
        path: PathBuf,
        params: HlsParams,
    },
    ExtractSubtitle {
        path: PathBuf,
        stream_index: i32,
    },
    ResolveStart {
        path: PathBuf,
        secs: f64,
    },
    Hls {
        input: PathBuf,
        out_dir: PathBuf,
        params: HlsParams,
        /// The GPU a hardware transcode uses, `None` for the backend's default.
        #[serde(default)]
        hwaccel_device: Option<String>,
        /// How many segments the job may get ahead of the client's `pos`.
        max_ahead_segments: u64,
        /// Set for a stream of the whole item, whose playlist the host has written already.
        #[serde(default)]
        whole: Option<WholeJob>,
    },
    Fmp4 {
        input: PathBuf,
        copy_video: bool,
        hwaccel: HwAccel,
        /// The GPU a hardware transcode uses, `None` for the backend's default.
        #[serde(default)]
        hwaccel_device: Option<String>,
        start_secs: Option<f64>,
        max_height: Option<u32>,
        video_bitrate: Option<u32>,
        audio_stream_index: Option<usize>,
    },
    /// Opens the hardware backend's devices and encodes a few frames with it, answering with
    /// the encoder and device used: the startup check of `--hwaccel`.
    #[serde(rename = "hwaccel_probe")]
    HwAccelProbe {
        hwaccel: HwAccel,
        device: Option<String>,
    },
    /// Makes trickplay sheets of `media` into `out_dir` at nice value `nice` (see
    /// [`crate::trickplay`]).
    Trickplay {
        media: PathBuf,
        out_dir: PathBuf,
        params: crate::trickplay::TrickplayParams,
        nice: i32,
    },
}

impl WorkerRequest {
    /// Short name of the job, for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Probe { .. } => "probe",
            Self::Keyframes { .. } => "keyframes",
            Self::KeyframeIndex { .. } => "keyframe_index",
            Self::Thumbnail { .. } => "thumbnail",
            Self::ResizeImage { .. } => "resize_image",
            Self::ExtractSubtitle { .. } => "extract_subtitle",
            Self::ResolveStart { .. } => "resolve_start",
            Self::Hls { .. } => "hls",
            Self::Fmp4 { .. } => "fmp4",
            Self::HwAccelProbe { .. } => "hwaccel_probe",
            Self::Trickplay { .. } => "trickplay",
        }
    }

    /// The media file the job reads, if any, and the file or directory it writes, if any.
    pub fn paths(&self) -> (Option<&Path>, Option<&Path>) {
        match self {
            Self::Probe { path }
            | Self::Keyframes { path }
            | Self::KeyframeIndex { path, .. }
            | Self::ExtractSubtitle { path, .. }
            | Self::ResolveStart { path, .. } => (Some(path), None),
            Self::Thumbnail { media, out } => (Some(media), Some(out)),
            Self::Trickplay { media, out_dir, .. } => (Some(media), Some(out_dir)),
            Self::ResizeImage { src, dst, .. } => (Some(src), Some(dst)),
            Self::Hls { input, out_dir, .. } => (Some(input), Some(out_dir)),
            Self::Fmp4 { input, .. } => (Some(input), None),
            Self::HwAccelProbe { .. } => (None, None),
        }
    }

    /// The hardware backend the job uses and the device it was told to use.
    fn hwaccel(&self) -> (HwAccel, Option<&str>) {
        match self {
            Self::Hls {
                params,
                hwaccel_device,
                ..
            } => (params.hwaccel, hwaccel_device.as_deref()),
            Self::Fmp4 {
                hwaccel,
                hwaccel_device,
                ..
            } => (*hwaccel, hwaccel_device.as_deref()),
            Self::HwAccelProbe { hwaccel, device } => (*hwaccel, device.as_deref()),
            _ => (HwAccel::None, None),
        }
    }

    /// What the job's worker may use: its input read-only (that file only, not the directory
    /// around it), the directory it writes its output into, CPU time for jobs that end on
    /// their own (transcodes run as long as the client watches) and, for a GPU backend, its
    /// devices.
    pub fn sandbox_policy(&self) -> SandboxPolicy {
        let (input, _) = self.paths();
        let write_paths = match self {
            Self::Hls { out_dir, .. } | Self::Trickplay { out_dir, .. } => vec![out_dir.clone()],
            Self::Thumbnail { out: file, .. } | Self::ResizeImage { dst: file, .. } => file
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .into_iter()
                .collect(),
            Self::Probe { .. }
            | Self::Keyframes { .. }
            | Self::KeyframeIndex { .. }
            | Self::ExtractSubtitle { .. }
            | Self::ResolveStart { .. }
            | Self::Fmp4 { .. }
            | Self::HwAccelProbe { .. } => Vec::new(),
        };
        let cpu_secs = match self {
            Self::Probe { .. }
            | Self::Keyframes { .. }
            | Self::KeyframeIndex { .. }
            | Self::ResolveStart { .. }
            | Self::Thumbnail { .. }
            | Self::ResizeImage { .. }
            | Self::HwAccelProbe { .. } => Some(60),
            Self::ExtractSubtitle { .. } => Some(120),
            // A whole film is decoded, for as long as that takes at low priority.
            Self::Hls { .. } | Self::Fmp4 { .. } | Self::Trickplay { .. } => None,
        };
        let (hwaccel, device) = self.hwaccel();
        let nvenc = hwaccel == HwAccel::Nvenc;
        let device_paths = match hwaccel {
            // CUDA opens the NVIDIA device nodes (its device is an index, not a path).
            HwAccel::Nvenc => nvidia_devices(),
            // `/dev/dri` is granted to every worker; a render node chosen elsewhere is added.
            HwAccel::Vaapi | HwAccel::Qsv => device
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .into_iter()
                .collect(),
            HwAccel::None | HwAccel::VideoToolbox => Vec::new(),
        };
        SandboxPolicy {
            read_paths: input.map(Path::to_path_buf).into_iter().collect(),
            write_paths,
            cpu_secs,
            device_paths,
            gpu: hwaccel.uses_device_nodes(),
            // CUDA reserves a lot of address space.
            unlimited_address_space: nvenc,
            ..Default::default()
        }
    }

    /// How long a result job may run before its worker is killed. Streams have no limit.
    fn timeout(&self) -> Option<Duration> {
        match self {
            Self::Probe { .. }
            | Self::Keyframes { .. }
            | Self::KeyframeIndex { .. }
            | Self::ResolveStart { .. } => Some(Duration::from_secs(30)),
            Self::Thumbnail { .. } | Self::ResizeImage { .. } => Some(Duration::from_secs(60)),
            // Opening a GPU and encoding a few frames takes seconds at most.
            Self::HwAccelProbe { .. } => Some(Duration::from_secs(30)),
            // It reads through the whole file, which takes long on slow network storage.
            Self::ExtractSubtitle { .. } => Some(Duration::from_secs(600)),
            Self::Trickplay { .. } => Some(crate::trickplay::TRICKPLAY_TIMEOUT),
            Self::Hls { .. } | Self::Fmp4 { .. } => None,
        }
    }
}

/// The NVIDIA device nodes that exist (`/dev/nvidiactl`, `/dev/nvidia0`, `/dev/nvidia-uvm`, ...).
fn nvidia_devices() -> Vec<PathBuf> {
    nvidia_nodes_in(Path::new("/dev"))
}

/// The entries of `dir` whose name starts with `nvidia`.
fn nvidia_nodes_in(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_name().as_encoded_bytes().starts_with(b"nvidia"))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

/// The answer of a result job: `{"ok": <value>}` or `{"err": "<message>"}`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum WorkerResponse<T> {
    Ok(T),
    Err(String),
}

/// The line that tells an HLS worker the client has requested segment `segment`.
fn pos_line(segment: u64) -> String {
    format!("pos {segment}\n")
}

fn parse_pos_line(line: &str) -> Option<u64> {
    line.strip_prefix("pos ")?.trim().parse().ok()
}

/// The line with which an HLS worker says that it has finished segment `segment`.
fn segment_line(segment: u64) -> String {
    format!("seg {segment}\n")
}

fn parse_segment_line(line: &str) -> Option<u64> {
    line.strip_prefix("seg ")?.trim().parse().ok()
}

static WORKER_EXE: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Sets the executable that runs media jobs as `<exe> __media-worker`. `None` (the default)
/// runs them in-process.
pub fn set_worker_executable(exe: Option<PathBuf>) {
    *WORKER_EXE.write().unwrap_or_else(|e| e.into_inner()) = exe;
}

/// The executable media jobs run in, or `None` when they run in-process.
pub fn worker_executable() -> Option<PathBuf> {
    WORKER_EXE.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Entry point of a worker process: reads one request from stdin, runs it and returns the exit
/// code (0 done, 1 the job failed, 2 no valid request).
pub fn worker_main() -> i32 {
    init_logging();
    let request = match read_request() {
        Ok(request) => request,
        Err(e) => {
            error!(error = %e, "media worker got no valid request");
            return 2;
        }
    };
    crash_hook();
    // The request is known and no media has been opened yet, nor a thread started.
    if let Err(e) = crate::sandbox::apply(&request.sandbox_policy()) {
        error!(error = %e, "could not sandbox the media worker, not running the job");
        return match request {
            WorkerRequest::Hls { .. } | WorkerRequest::Fmp4 { .. } => 1,
            _ => respond::<()>(Err(format!("could not sandbox the media worker: {e}"))),
        };
    }
    if let Some(code) = report_limits_hook() {
        return code;
    }
    run(request)
}

/// Logs to stderr, filtered by `RUST_LOG`, so stdout carries only the job's output.
fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .without_time()
        .try_init();
}

fn read_request() -> Result<WorkerRequest, String> {
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&line).map_err(|e| e.to_string())
}

/// Test hook: in debug builds, `JF_MEDIA_WORKER_TEST_CRASH=1` makes the worker abort once it
/// has read its request.
fn crash_hook() {
    #[cfg(debug_assertions)]
    if std::env::var_os("JF_MEDIA_WORKER_TEST_CRASH").is_some_and(|v| v == "1") {
        std::process::abort();
    }
}

/// Test hook: in debug builds, `JF_MEDIA_WORKER_REPORT_LIMITS=1` makes the worker answer with
/// its resource limits once it is sandboxed, instead of running the job. Returns the exit code
/// when it did.
fn report_limits_hook() -> Option<i32> {
    #[cfg(all(unix, debug_assertions))]
    if std::env::var_os("JF_MEDIA_WORKER_REPORT_LIMITS").is_some_and(|v| v == "1") {
        return Some(respond(
            crate::sandbox::current_limits().map_err(|e| e.to_string()),
        ));
    }
    None
}

fn run(request: WorkerRequest) -> i32 {
    match request {
        WorkerRequest::Probe { path } => respond(Ok(crate::probe::probe_file_sync(&path))),
        WorkerRequest::Keyframes { path } => {
            respond(Ok(crate::keyframes::extract_keyframes_sync(&path)))
        }
        WorkerRequest::Thumbnail { media, out } => {
            respond(Ok(crate::transcode::extract_thumbnail_sync(&media, &out)))
        }
        WorkerRequest::ResizeImage {
            src,
            dst,
            max_width,
            max_height,
            quality,
        } => respond(Ok(crate::transcode::resize_image_jpeg_sync(
            &src, &dst, max_width, max_height, quality,
        ))),
        WorkerRequest::KeyframeIndex { path, params } => respond(
            crate::transcode::keyframe_index_sync(&path, &params).map_err(|e| e.to_string()),
        ),
        WorkerRequest::ExtractSubtitle { path, stream_index } => respond(
            crate::subtitles::extract_subtitle_sync(&path, stream_index).map_err(|e| e.to_string()),
        ),
        WorkerRequest::ResolveStart { path, secs } => respond(Ok(
            crate::subtitles::resolve_actual_start_secs_sync(&path, secs),
        )),
        WorkerRequest::Hls {
            input,
            out_dir,
            params,
            hwaccel_device,
            max_ahead_segments,
            whole,
        } => run_hls(
            &input,
            &out_dir,
            &params,
            hwaccel_device.as_deref(),
            max_ahead_segments,
            whole.as_ref(),
        ),
        WorkerRequest::Fmp4 {
            input,
            copy_video,
            hwaccel,
            hwaccel_device,
            start_secs,
            max_height,
            video_bitrate,
            audio_stream_index,
        } => run_fmp4(
            &input,
            copy_video,
            hwaccel,
            hwaccel_device.as_deref(),
            start_secs,
            max_height,
            video_bitrate,
            audio_stream_index,
        ),
        WorkerRequest::HwAccelProbe { hwaccel, device } => respond(
            crate::transcode::probe_hw_encoding_sync(hwaccel, device.as_deref()),
        ),
        WorkerRequest::Trickplay {
            media,
            out_dir,
            params,
            nice,
        } => {
            crate::trickplay::set_priority(nice);
            let never = AtomicBool::new(false);
            respond(crate::trickplay::generate_sync(&media, &out_dir, &params, &never))
        }
    }
}

/// Writes a result job's answer line to stdout.
fn respond<T: Serialize>(result: Result<T, String>) -> i32 {
    let response = match result {
        Ok(value) => WorkerResponse::Ok(value),
        Err(e) => WorkerResponse::Err(e),
    };
    let mut out = std::io::stdout().lock();
    let written = serde_json::to_writer(&mut out, &response)
        .map_err(std::io::Error::from)
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    match written {
        Ok(()) => 0,
        Err(e) => {
            error!(error = %e, "could not send the media worker's answer");
            1
        }
    }
}

fn run_hls(
    input: &Path,
    out_dir: &Path,
    params: &HlsParams,
    hwaccel_device: Option<&str>,
    max_ahead_segments: u64,
    whole: Option<&WholeJob>,
) -> i32 {
    let cancel = Arc::new(AtomicBool::new(false));
    let client_segment = Arc::new(AtomicU64::new(whole.map_or(0, |job| job.first_segment)));
    {
        let cancel = cancel.clone();
        let client_segment = client_segment.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if let Some(segment) = parse_pos_line(&line) {
                    client_segment.fetch_max(segment, Ordering::SeqCst);
                }
            }
            // The host has gone: stop rather than transcode for nobody.
            cancel.store(true, Ordering::SeqCst);
        });
    }
    let pacer = HlsPacer::new(&client_segment, max_ahead_segments);
    let result = match whole {
        Some(job) => crate::transcode::run_whole_hls_sync(
            input,
            out_dir,
            params,
            hwaccel_device,
            job,
            &cancel,
            &pacer,
            &mut |segment| {
                let mut out = std::io::stdout().lock();
                // The host has gone if this fails: the end of the input says so as well.
                let _ = out.write_all(segment_line(segment).as_bytes()).and_then(|()| out.flush());
            },
        ),
        None => crate::transcode::run_hls_transcode_sync(
            input,
            out_dir,
            params,
            hwaccel_device,
            &cancel,
            pacer,
        ),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            error!(error = %e, "HLS transcode failed");
            1
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_fmp4(
    input: &Path,
    copy_video: bool,
    hwaccel: HwAccel,
    hwaccel_device: Option<&str>,
    start_secs: Option<f64>,
    max_height: Option<u32>,
    video_bitrate: Option<u32>,
    audio_stream_index: Option<usize>,
) -> i32 {
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    let writer = std::thread::spawn(move || {
        let mut out = std::io::stdout().lock();
        while let Some(Ok(chunk)) = rx.blocking_recv() {
            if out.write_all(&chunk).and_then(|()| out.flush()).is_err() {
                // The host has gone: dropping `rx` stops the transcode at its next write.
                break;
            }
        }
    });
    let result = crate::transcode::run_fmp4_stream_sync(
        input,
        copy_video,
        hwaccel,
        hwaccel_device,
        start_secs,
        max_height,
        video_bitrate,
        audio_stream_index,
        tx,
    );
    let _ = writer.join();
    match result {
        Ok(()) => 0,
        Err(e) => {
            error!(error = %e, "fMP4 transcode failed");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pos_lines_round_trip() {
        assert_eq!(parse_pos_line(pos_line(12).trim_end()), Some(12));
        assert_eq!(parse_pos_line("pos x"), None);
        assert_eq!(parse_pos_line("stop"), None);
    }

    #[test]
    fn subtitle_extraction_may_take_ten_minutes() {
        let request = WorkerRequest::ExtractSubtitle {
            path: "/media/a.mkv".into(),
            stream_index: 2,
        };
        assert_eq!(request.timeout(), Some(Duration::from_secs(600)));
    }

    #[test]
    fn segment_lines_name_the_finished_segment() {
        assert_eq!(segment_line(12), "seg 12\n");
        assert_eq!(parse_segment_line("seg 12"), Some(12));
        for other in ["pos 12", "seg", "seg -1", "seg 1 2", "", "seg 99999999999999999999"] {
            assert_eq!(parse_segment_line(other), None, "{other}");
        }
    }

    #[test]
    fn requests_are_one_json_line() {
        let request = WorkerRequest::Hls {
            input: "/media/a.mkv".into(),
            out_dir: "/data/transcodes/s1".into(),
            params: HlsParams::default(),
            hwaccel_device: Some("/dev/dri/renderD129".into()),
            max_ahead_segments: 10,
            whole: None,
        };
        let line = serde_json::to_string(&request).unwrap();
        assert!(!line.contains('\n'));
        assert!(line.starts_with(r#"{"job":"hls","#), "{line}");
        let back: WorkerRequest = serde_json::from_str(&line).unwrap();
        let (input, output) = back.paths();
        assert_eq!(input, Some(Path::new("/media/a.mkv")));
        assert_eq!(output, Some(Path::new("/data/transcodes/s1")));
        assert_eq!(
            back.hwaccel(),
            (HwAccel::None, Some("/dev/dri/renderD129"))
        );

        // A request without a device, as one from before devices could be chosen.
        let line = line.replace(r#""hwaccel_device":"/dev/dri/renderD129","#, "");
        assert!(!line.contains("hwaccel_device"), "{line}");
        let back: WorkerRequest = serde_json::from_str(&line).unwrap();
        assert_eq!(back.hwaccel(), (HwAccel::None, None));
    }

    #[test]
    fn the_hwaccel_probe_reads_no_media() {
        let request = WorkerRequest::HwAccelProbe {
            hwaccel: HwAccel::Vaapi,
            device: Some("/dev/dri/renderD129".into()),
        };
        let line = serde_json::to_string(&request).unwrap();
        assert!(line.starts_with(r#"{"job":"hwaccel_probe","#), "{line}");
        assert_eq!(request.paths(), (None, None));
        assert_eq!(request.timeout(), Some(Duration::from_secs(30)));
        let policy = request.sandbox_policy();
        assert!(policy.read_paths.is_empty());
        assert!(policy.write_paths.is_empty());
        assert_eq!(policy.cpu_secs, Some(60));
        assert!(policy.gpu);
    }

    #[test]
    fn sandbox_policy_follows_the_request() {
        let policy = |request: WorkerRequest| {
            let p = request.sandbox_policy();
            (p.read_paths, p.write_paths, p.cpu_secs)
        };
        let media = || PathBuf::from("/media/Show/a.mkv");
        let read = || vec![media()];

        assert_eq!(
            policy(WorkerRequest::Probe { path: media() }),
            (read(), vec![], Some(60))
        );
        assert_eq!(
            policy(WorkerRequest::Keyframes { path: media() }),
            (read(), vec![], Some(60))
        );
        assert_eq!(
            policy(WorkerRequest::ResolveStart {
                path: media(),
                secs: 1.0
            }),
            (read(), vec![], Some(60))
        );
        assert_eq!(
            policy(WorkerRequest::ExtractSubtitle {
                path: media(),
                stream_index: 2
            }),
            (read(), vec![], Some(120))
        );
        assert_eq!(
            policy(WorkerRequest::Thumbnail {
                media: media(),
                out: "/data/thumbs/x.jpg".into()
            }),
            (read(), vec![PathBuf::from("/data/thumbs")], Some(60))
        );
        assert_eq!(
            policy(WorkerRequest::ResizeImage {
                src: media(),
                dst: "/data/cache/images/x.jpg".into(),
                max_width: Some(100),
                max_height: None,
                quality: None,
            }),
            (read(), vec![PathBuf::from("/data/cache/images")], Some(60))
        );
        assert_eq!(
            policy(WorkerRequest::Hls {
                input: media(),
                out_dir: "/data/transcodes/s1".into(),
                params: HlsParams::default(),
                hwaccel_device: None,
                max_ahead_segments: 10,
                whole: None,
            }),
            (read(), vec![PathBuf::from("/data/transcodes/s1")], None)
        );
        assert_eq!(
            policy(WorkerRequest::Fmp4 {
                input: media(),
                copy_video: true,
                hwaccel: HwAccel::None,
                hwaccel_device: None,
                start_secs: None,
                max_height: None,
                video_bitrate: None,
                audio_stream_index: None,
            }),
            (read(), vec![], None)
        );
        // Only NVENC jobs get the NVIDIA device nodes and no address-space limit.
        let hls = |hwaccel| WorkerRequest::Hls {
            input: media(),
            out_dir: "/data/transcodes/s1".into(),
            params: HlsParams {
                hwaccel,
                ..HlsParams::default()
            },
            hwaccel_device: None,
            max_ahead_segments: 10,
            whole: None,
        };
        let fmp4 = |hwaccel| WorkerRequest::Fmp4 {
            input: media(),
            copy_video: false,
            hwaccel,
            hwaccel_device: None,
            start_secs: None,
            max_height: None,
            video_bitrate: None,
            audio_stream_index: None,
        };
        let nvidia_node = |node: &PathBuf| {
            node.parent() == Some(Path::new("/dev"))
                && node
                    .file_name()
                    .is_some_and(|name| name.as_encoded_bytes().starts_with(b"nvidia"))
        };
        for request in [hls(HwAccel::Nvenc), fmp4(HwAccel::Nvenc)] {
            let p = request.sandbox_policy();
            assert!(p.unlimited_address_space);
            assert!(p.device_paths.iter().all(nvidia_node), "{:?}", p.device_paths);
        }
        for request in [hls(HwAccel::Vaapi), fmp4(HwAccel::None), hls(HwAccel::None)] {
            let p = request.sandbox_policy();
            assert!(!p.unlimited_address_space);
            assert!(p.device_paths.is_empty());
        }
        // Jobs on a GPU may read what its drivers read to identify it.
        for (request, gpu) in [
            (hls(HwAccel::Vaapi), true),
            (hls(HwAccel::Qsv), true),
            (fmp4(HwAccel::Nvenc), true),
            (hls(HwAccel::VideoToolbox), false),
            (fmp4(HwAccel::None), false),
        ] {
            assert_eq!(request.sandbox_policy().gpu, gpu, "{request:?}");
        }
        // A chosen render node is granted besides /dev/dri; a CUDA device index is no path.
        let with_device = |hwaccel, device: &str| WorkerRequest::Fmp4 {
            input: media(),
            copy_video: false,
            hwaccel,
            hwaccel_device: Some(device.to_string()),
            start_secs: None,
            max_height: None,
            video_bitrate: None,
            audio_stream_index: None,
        };
        let node = "/dev/dri/by-path/pci-0000:00:02.0-render";
        for hwaccel in [HwAccel::Vaapi, HwAccel::Qsv] {
            assert_eq!(
                with_device(hwaccel, node).sandbox_policy().device_paths,
                vec![PathBuf::from(node)]
            );
        }
        let p = with_device(HwAccel::Nvenc, "1").sandbox_policy();
        assert!(p.device_paths.iter().all(nvidia_node), "{:?}", p.device_paths);
        assert!(with_device(HwAccel::VideoToolbox, node)
            .sandbox_policy()
            .device_paths
            .is_empty());
        assert!(!WorkerRequest::Probe { path: media() }
            .sandbox_policy()
            .unlimited_address_space);
        // An output file without a directory gets nothing to write to.
        assert_eq!(
            policy(WorkerRequest::Thumbnail {
                media: media(),
                out: "x.jpg".into()
            })
            .1,
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn a_trickplay_job_writes_its_folder_without_a_cpu_limit() {
        let request = WorkerRequest::Trickplay {
            media: "/media/Show/a.mkv".into(),
            out_dir: "/data/trickplay/ab/abcd/.tmp-1".into(),
            params: crate::trickplay::TrickplayParams {
                widths: vec![320],
                interval_ms: 10_000,
                tile_width: 10,
                tile_height: 10,
                jpeg_quality: 90,
                keyframes_only: false,
                threads: 1,
            },
            nice: 10,
        };
        let line = serde_json::to_string(&request).unwrap();
        assert!(line.starts_with(r#"{"job":"trickplay","#), "{line}");
        let policy = request.sandbox_policy();
        assert_eq!(policy.read_paths, [PathBuf::from("/media/Show/a.mkv")]);
        assert_eq!(policy.write_paths, [PathBuf::from("/data/trickplay/ab/abcd/.tmp-1")]);
        assert_eq!(policy.cpu_secs, None);
        assert!(!policy.gpu);
        assert_eq!(request.timeout(), Some(crate::trickplay::TRICKPLAY_TIMEOUT));
    }

    #[test]
    fn nvidia_devices_are_the_nodes_named_nvidia() {
        let dev = std::env::temp_dir().join(format!("jf-dev-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dev).unwrap();
        for name in ["nvidia0", "nvidiactl", "nvidia-uvm", "null", "dri", "not-nvidia"] {
            std::fs::write(dev.join(name), b"").unwrap();
        }
        let mut nodes = nvidia_nodes_in(&dev);
        nodes.sort();
        let expected = ["nvidia-uvm", "nvidia0", "nvidiactl"].map(|name| dev.join(name));
        assert_eq!(nodes, expected);
        let _ = std::fs::remove_dir_all(&dev);
    }

    #[test]
    fn answers_are_ok_or_err() {
        let ok = serde_json::to_string(&WorkerResponse::Ok(Some(1.5))).unwrap();
        assert_eq!(ok, r#"{"ok":1.5}"#);
        let err = serde_json::to_string(&WorkerResponse::<()>::Err("bad".into())).unwrap();
        assert_eq!(err, r#"{"err":"bad"}"#);
    }
}
