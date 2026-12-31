//! Media jobs in a separate worker process: `jf-media-worker` here, the server binary itself
//! (`jf-server __media-worker`) in production. Both run `jf_media::worker::worker_main`.

mod common;

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use jf_media::probe::probe_file_sync;
use jf_media::worker::{set_worker_executable, WorkerRequest, WORKER_ARG};
use jf_media::{
    check_hwaccel, extract_embedded_subtitle_vtt, extract_keyframes, extract_thumbnail_jpeg,
    probe_file, resize_image_jpeg, resolve_actual_start_secs, HlsParams, HwAccel,
    SessionRequester, TranscodeError, TranscodeLimits, TranscodeManager,
};
use tokio::sync::RwLock;

use common::ffmpeg;

/// Every test holds this while it runs. Tests that set the worker's debug environment, or that
/// look for this process's worker processes, hold it exclusively, so no other worker runs
/// meanwhile.
static WORKERS: RwLock<()> = RwLock::const_new(());

fn use_worker() {
    set_worker_executable(Some(env!("CARGO_BIN_EXE_jf-media-worker").into()));
}

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "jf-worker-{name}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes `clip.mkv` into `dir`: H.264 (320x240, 25 fps, a keyframe every second) + AAC, and an
/// SRT subtitle as stream 2.
/// Each length is encoded once per test process; every test gets a file of its own with those
/// bytes.
fn make_clip(dir: &Path, seconds: u32) -> PathBuf {
    type Clips = Mutex<HashMap<u32, Arc<OnceLock<Vec<u8>>>>>;
    static CLIPS: LazyLock<Clips> = LazyLock::new(Default::default);
    let cached = CLIPS.lock().unwrap().entry(seconds).or_default().clone();
    let bytes = cached.get_or_init(|| std::fs::read(encode_clip(dir, seconds)).unwrap());
    let clip = dir.join("clip.mkv");
    std::fs::write(&clip, bytes).unwrap();
    clip
}

fn encode_clip(dir: &Path, seconds: u32) -> PathBuf {
    let srt = dir.join("sub.srt");
    std::fs::write(&srt, "1\n00:00:00,500 --> 00:00:01,500\nWorker subtitle\n").unwrap();
    let clip = dir.join("clip.mkv");
    let status = Command::new(ffmpeg())
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=duration={seconds}:size=320x240:rate=25"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:duration={seconds}"))
        .arg("-i")
        .arg(&srt)
        .args(["-map", "0:v", "-map", "1:a", "-map", "2:s"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "25"])
        .args(["-c:a", "aac", "-c:s", "srt"])
        .arg(&clip)
        .status()
        .expect("run ffmpeg");
    assert!(status.success());
    clip
}

/// PIDs of this process's media worker processes.
fn worker_pids() -> Vec<i32> {
    let out = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,command="])
        .output()
        .expect("run ps");
    let me = std::process::id() as i32;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid: i32 = fields.next()?.parse().ok()?;
            let ppid: i32 = fields.next()?.parse().ok()?;
            (ppid == me && fields.any(|arg| arg == "__media-worker")).then_some(pid)
        })
        .collect()
}

/// True while `pid` exists, including as an unreaped zombie.
fn is_alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn wait_for(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The PID of this process's only worker, once it runs. Needs `WORKERS` held exclusively.
async fn single_worker() -> i32 {
    let mut pid = None;
    wait_for("a media worker process", Duration::from_secs(10), || {
        let pids = worker_pids();
        pid = pids.first().copied();
        pids.len() == 1
    })
    .await;
    pid.unwrap()
}

fn segment_count(session: &Path) -> usize {
    std::fs::read_dir(session)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".ts"))
                .count()
        })
        .unwrap_or(0)
}

fn hls_finished(session: &Path) -> bool {
    std::fs::read_to_string(session.join("main.m3u8"))
        .is_ok_and(|m3u8| m3u8.contains("#EXT-X-ENDLIST"))
}

/// Sets the worker's crash hook until dropped. Only while holding `WORKERS` exclusively.
struct CrashHook;

impl CrashHook {
    fn set() -> Self {
        unsafe { std::env::set_var("JF_MEDIA_WORKER_TEST_CRASH", "1") };
        Self
    }
}

impl Drop for CrashHook {
    fn drop(&mut self) {
        unsafe { std::env::remove_var("JF_MEDIA_WORKER_TEST_CRASH") };
    }
}

/// A named pipe that serves `data` and then stays open, so a job reading it keeps running
/// until it is killed.
struct HeldSource {
    path: PathBuf,
    _release: std::sync::mpsc::Sender<()>,
}

impl HeldSource {
    fn new(path: PathBuf, data: Vec<u8>) -> Self {
        let status = Command::new("mkfifo").arg(&path).status().expect("run mkfifo");
        assert!(status.success());
        let (release, released) = std::sync::mpsc::channel::<()>();
        let fifo = path.clone();
        std::thread::spawn(move || {
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&fifo) {
                let _ = f.write_all(&data);
                let _ = released.recv();
            }
        });
        Self {
            path,
            _release: release,
        }
    }
}

#[tokio::test]
async fn worker_probe_matches_in_process() {
    let _workers = WORKERS.read().await;
    use_worker();
    let dir = test_dir("probe");
    let clip = make_clip(&dir, 2);

    let in_process = probe_file_sync(&clip).expect("in-process probe");
    let from_worker = probe_file(&clip).await.expect("worker probe");
    assert_eq!(from_worker, in_process);
    assert_eq!(from_worker.streams.len(), 3);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn worker_runs_every_result_job() {
    let _workers = WORKERS.read().await;
    use_worker();
    let dir = test_dir("results");
    let clip = make_clip(&dir, 3);

    let keyframes = extract_keyframes(&clip).await.expect("keyframes");
    assert!(keyframes.total_duration > 0);
    assert!(keyframes.keyframe_ticks.len() >= 3, "{keyframes:?}");

    let thumb = dir.join("thumbs").join("clip.jpg");
    assert!(extract_thumbnail_jpeg(&clip, &thumb).await);
    assert!(std::fs::read(&thumb).unwrap().starts_with(&[0xFF, 0xD8]));

    let small = dir.join("cache").join("small.jpg");
    let resized = resize_image_jpeg(&thumb, &small, Some(100), None, Some(80))
        .await
        .expect("resized image");
    assert!(resized.starts_with(&[0xFF, 0xD8]));
    assert_eq!(std::fs::read(&small).unwrap(), resized);

    let vtt = extract_embedded_subtitle_vtt(&clip, 2).await.expect("subtitle");
    assert!(vtt.starts_with("WEBVTT") && vtt.contains("Worker subtitle"), "{vtt}");
    assert!(extract_embedded_subtitle_vtt(&clip, 9).await.is_err());

    // Seeking to 1.5 s lands on the keyframe at 1 s.
    let start = resolve_actual_start_secs(&clip, 1.5).await;
    assert!((0.9..1.1).contains(&start), "start {start}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A hardware backend this machine lacks: VAAPI on macOS, VideoToolbox elsewhere.
fn missing_hwaccel() -> HwAccel {
    if cfg!(target_os = "macos") {
        HwAccel::Vaapi
    } else {
        HwAccel::VideoToolbox
    }
}

#[tokio::test]
async fn worker_turns_off_a_hwaccel_that_does_not_work() {
    let _workers = WORKERS.read().await;
    use_worker();
    assert_eq!(check_hwaccel(missing_hwaccel(), None).await, HwAccel::None);
    assert_eq!(
        check_hwaccel(HwAccel::Vaapi, Some("/dev/dri/no-such-render-node".into())).await,
        HwAccel::None
    );
}

/// The startup check runs in a sandboxed worker, like the transcodes it stands for.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn worker_hwaccel_check_passes_with_videotoolbox() {
    let _workers = WORKERS.read().await;
    use_worker();
    assert_eq!(
        check_hwaccel(HwAccel::VideoToolbox, None).await,
        HwAccel::VideoToolbox
    );
}

#[tokio::test]
async fn worker_fmp4_streams_bytes() {
    let _workers = WORKERS.read().await;
    use_worker();
    let dir = test_dir("fmp4");
    let clip = make_clip(&dir, 3);
    let mgr = TranscodeManager::new(dir.join("t"), HwAccel::None);

    let mut rx = mgr
        .start_fmp4_stream("userA", &clip, true, HwAccel::None, None, None, None, None)
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = rx.recv().await {
        bytes.extend_from_slice(&chunk.expect("stream chunk"));
    }
    assert_eq!(&bytes[4..8], b"ftyp");
    let out = dir.join("out.mp4");
    std::fs::write(&out, &bytes).unwrap();
    let probed = probe_file_sync(&out).expect("probe the streamed fMP4");
    assert!(probed.streams.iter().any(|s| s.codec.as_deref() == Some("h264")));
    assert!(probed.streams.iter().any(|s| s.codec.as_deref() == Some("aac")));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn worker_hls_produces_playlist() {
    let _workers = WORKERS.read().await;
    use_worker();
    let dir = test_dir("hls");
    let clip = make_clip(&dir, 6);
    let mgr = TranscodeManager::new(dir.join("hls"), HwAccel::None);
    let remux = HlsParams {
        max_height: None,
        ..Default::default()
    };

    let session = mgr
        .ensure_hls_session_for_user("w1", "userA", &clip, &remux)
        .await
        .unwrap();
    wait_for("the HLS job to finish", Duration::from_secs(20), || {
        hls_finished(&session)
    })
    .await;
    let m3u8 = std::fs::read_to_string(session.join("main.m3u8")).unwrap();
    assert!(m3u8.contains("seg_00000.ts"), "{m3u8}");
    let segment = probe_file_sync(&session.join("seg_00000.ts")).expect("probe a segment");
    assert!(segment.streams.iter().any(|s| s.codec.as_deref() == Some("h264")));

    mgr.cleanup_all().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn worker_hls_follows_client_position() {
    let _workers = WORKERS.write().await;
    use_worker();
    let dir = test_dir("pace");
    let clip = make_clip(&dir, 60);
    let limits = TranscodeLimits {
        max_ahead_segments: 2,
        ..Default::default()
    };
    let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
    // A remux, which on its own writes the whole minute in well under a second.
    let remux = HlsParams {
        max_height: None,
        ..Default::default()
    };
    let session = mgr
        .ensure_hls_session_for_user("pace", "userA", &clip, &remux)
        .await
        .unwrap();

    // Once it has written up to the client's allowance, it has a while to overrun it.
    wait_for("the job to write its allowance", Duration::from_secs(20), || {
        segment_count(&session) >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let written = segment_count(&session);
    assert!(written <= 3, "{written} segments written with no segment request");
    assert!(!hls_finished(&session));

    mgr.note_segment_request("pace", 10).await.unwrap();
    wait_for("the job to go on", Duration::from_secs(20), || {
        segment_count(&session) > 3
    })
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let written = segment_count(&session);
    assert!(written <= 13, "{written} segments written after a request for segment 10");

    // Stopping the session kills its worker, which is still waiting for the client.
    let pid = single_worker().await;
    assert!(mgr.stop_session("pace").await);
    wait_for("the stopped session's worker to exit", Duration::from_secs(2), || {
        !is_alive(pid)
    })
    .await;
    assert!(!session.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_worker_makes_a_whole_items_segments_where_the_player_is() {
    let _workers = WORKERS.write().await;
    use_worker();
    let dir = test_dir("whole");
    let clip = make_clip(&dir, 120);
    let limits = TranscodeLimits {
        per_user: 1,
        max_ahead_segments: 2,
        slot_wait: Duration::from_millis(200),
        ..Default::default()
    };
    let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
    let remux = HlsParams {
        max_height: None,
        ..Default::default()
    };
    let who = SessionRequester {
        user_id: "userA",
        item_id: "item1",
        any_owner: false,
    };
    let timeline = mgr
        .open_whole_item("whole", &who, &clip, &remux, 120.0, 0.0)
        .await
        .unwrap()
        .expect("a timeline");
    assert_eq!(timeline.segment_count(), 30);
    let fetch = async |index| mgr.whole_item_segment("whole", &clip, index).await;
    for index in 0..4 {
        fetch(index).await.unwrap().expect("the session");
    }
    let first = single_worker().await;

    // The worker says which segments it has finished: the next ones are waited for, not made by
    // another one. A seek replaces it, and its successor takes over the only slot.
    let far = fetch(20).await.unwrap().expect("the session");
    assert!(probe_file_sync(&far).is_some());
    wait_for("the first worker to exit", Duration::from_secs(2), || !is_alive(first)).await;
    let second = single_worker().await;
    assert_ne!(first, second);
    fetch(21).await.unwrap().expect("the session");
    assert_eq!(single_worker().await, second);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let written = segment_count(far.parent().unwrap());
    // 4 and 3 ahead at first, 2 and 3 ahead now.
    assert!(written <= 12, "{written} segments written");

    // Idle, it has no worker; and it gets one when the player goes on.
    assert_eq!(mgr.reap_idle_sessions(Duration::ZERO).await, 1);
    wait_for("the second worker to exit", Duration::from_secs(2), || !is_alive(second)).await;
    fetch(22).await.unwrap().expect("the session");
    let third = single_worker().await;

    // One that dies ends the session, as the player's new one shall start over.
    unsafe { libc::kill(third, libc::SIGKILL) };
    wait_for("the killed worker to be reaped", Duration::from_secs(5), || !is_alive(third)).await;
    let res = fetch(29).await;
    assert!(matches!(res, Err(TranscodeError::JobFailed)), "{res:?}");
    assert!(worker_pids().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn worker_crash_mid_hls_ends_the_session() {
    let _workers = WORKERS.write().await;
    use_worker();
    let dir = test_dir("midcrash");
    let clip = make_clip(&dir, 60);
    let limits = TranscodeLimits {
        per_user: 1,
        max_ahead_segments: 2,
        slot_wait: Duration::from_millis(200),
        ..Default::default()
    };
    let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
    let remux = HlsParams {
        max_height: None,
        ..Default::default()
    };

    // The next playlist request, or the next segment request, of a session whose worker died
    // mid-stream finds it gone, so the player starts over with a new session.
    for (sid, via_segment) in [("crash-playlist", false), ("crash-segment", true)] {
        let session = mgr
            .ensure_hls_session_for_user(sid, "userA", &clip, &remux)
            .await
            .unwrap();
        // The job waits at the client's allowance, so its worker still runs.
        let pid = single_worker().await;
        unsafe { libc::kill(pid, libc::SIGKILL) };
        wait_for("the killed worker to be reaped", Duration::from_secs(5), || {
            !is_alive(pid)
        })
        .await;

        let res = if via_segment {
            mgr.note_segment_request(sid, 1).await.map(|()| session.clone())
        } else {
            mgr.ensure_hls_session_for_user(sid, "userA", &clip, &remux)
                .await
        };
        assert!(matches!(res, Err(TranscodeError::JobFailed)), "{sid}: got {res:?}");
        assert!(!mgr.stop_session(sid).await, "{sid} is still in the session table");
        assert!(!session.exists(), "{sid}'s directory was not deleted");
    }

    // A request that creates a session is unaffected, and the crashed sessions' slot is free.
    let session = mgr
        .ensure_hls_session_for_user("crash-playlist", "userA", &clip, &remux)
        .await
        .expect("a new session under the crashed session's id");
    assert!(session.join("main.m3u8").is_file());

    mgr.cleanup_all().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn worker_crash_fails_job_not_process() {
    let _workers = WORKERS.write().await;
    use_worker();
    let dir = test_dir("crash");
    let clip = make_clip(&dir, 3);
    // One slot of each kind: the remuxes below take the remux slot, the HLS session the
    // transcode slot.
    let limits = TranscodeLimits {
        per_user: 1,
        remux_per_user: 1,
        slot_wait: Duration::from_millis(200),
        ..Default::default()
    };
    let mgr = TranscodeManager::with_limits(dir.join("t"), HwAccel::None, limits);

    {
        let _crash = CrashHook::set();
        assert!(probe_file(&clip).await.is_none());
        assert!(extract_keyframes(&clip).await.is_none());
        assert!(!extract_thumbnail_jpeg(&clip, &dir.join("thumb.jpg")).await);
        let small = dir.join("small.jpg");
        assert!(resize_image_jpeg(&clip, &small, Some(100), None, None).await.is_none());
        assert!(extract_embedded_subtitle_vtt(&clip, 2).await.is_err());
        // Falls back to the requested position.
        assert_eq!(resolve_actual_start_secs(&clip, 1.5).await, 1.5);

        let mut rx = mgr
            .start_fmp4_stream("userA", &clip, true, HwAccel::None, None, None, None, None)
            .await
            .expect("the slot is free");
        assert!(matches!(rx.recv().await, Some(Err(_))), "the stream ends with an error");
        assert!(rx.recv().await.is_none());

        let hls = mgr
            .ensure_hls_session_for_user("crash", "userA", &clip, &HlsParams::default())
            .await;
        assert!(hls.is_err(), "got {hls:?}");
        assert_eq!(worker_pids(), Vec::<i32>::new(), "crashed workers are reaped");
    }

    // The next job gets a fresh process, and the crashed jobs freed the user's only slot.
    assert!(probe_file(&clip).await.is_some());
    let mut rx = mgr
        .start_fmp4_stream("userA", &clip, true, HwAccel::None, None, None, None, None)
        .await
        .expect("the crashed jobs freed their slot");
    while let Some(chunk) = rx.recv().await {
        chunk.expect("stream chunk");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn worker_killed_when_stream_dropped() {
    let _workers = WORKERS.write().await;
    use_worker();
    let dir = test_dir("drop");
    let clip = make_clip(&dir, 4);
    let source = HeldSource::new(dir.join("held.mkv"), std::fs::read(&clip).unwrap());
    let mgr = TranscodeManager::new(dir.join("t"), HwAccel::None);

    let rx = mgr
        .start_fmp4_stream("userA", &source.path, true, HwAccel::None, None, None, None, None)
        .await
        .unwrap();
    // The worker waits for more input from the pipe, so it runs until it is killed.
    let pid = single_worker().await;
    drop(rx);
    wait_for("the worker to exit after the stream was dropped", Duration::from_secs(2), || {
        !is_alive(pid)
    })
    .await;

    drop(source);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Runs `request` in a worker started directly, as the host starts it, with the debug hook that
/// makes it answer with its resource limits once it is sandboxed instead of running the job.
fn sandboxed_limits(request: &WorkerRequest) -> serde_json::Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_jf-media-worker"))
        .arg(WORKER_ARG)
        .env("JF_MEDIA_WORKER_REPORT_LIMITS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the worker");
    let mut line = serde_json::to_vec(request).unwrap();
    line.push(b'\n');
    child.stdin.take().unwrap().write_all(&line).unwrap();
    let out = child.wait_with_output().expect("wait for the worker");
    assert!(out.status.success(), "worker exited with {}", out.status);
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).expect("a JSON answer");
    answer["ok"].clone()
}

#[tokio::test]
async fn sandbox_sets_core_and_nofile_limits() {
    let _workers = WORKERS.read().await;
    let dir = test_dir("limits");
    // Never opened: the worker answers with its limits instead of running the job.
    let media = dir.join("clip.mkv");

    let probe = sandboxed_limits(&WorkerRequest::Probe {
        path: media.clone(),
    });
    assert_eq!(probe["core"], 0, "{probe}");
    assert_eq!(probe["nofile"], 256, "{probe}");
    assert_eq!(probe["cpu"], 60, "{probe}");
    #[cfg(target_os = "linux")]
    assert_eq!(probe["address_space"], 4u64 << 30, "{probe}");

    let subtitle = sandboxed_limits(&WorkerRequest::ExtractSubtitle {
        path: media.clone(),
        stream_index: 2,
    });
    assert_eq!(subtitle["cpu"], 120, "{subtitle}");

    // Transcodes run as long as the client watches.
    let hls = sandboxed_limits(&WorkerRequest::Hls {
        input: media,
        out_dir: dir.join("session"),
        params: HlsParams::default(),
        hwaccel_device: None,
        max_ahead_segments: 10,
        whole: None,
    });
    assert_eq!(hls["core"], 0, "{hls}");
    assert_eq!(hls["nofile"], 256, "{hls}");
    assert!(hls["cpu"].is_null(), "{hls}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// True when the kernel offers Landlock to this process, false when it lacks it or a seccomp
/// filter blocks it.
#[cfg(target_os = "linux")]
fn landlock_available() -> bool {
    const LANDLOCK_CREATE_RULESET_VERSION: libc::c_uint = 1;
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0 as libc::size_t,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    abi >= 1
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn landlock_blocks_reading_outside_policy() {
    if !landlock_available() {
        eprintln!("skipped: Landlock is not available here (kernel or seccomp filter)");
        return;
    }
    let _workers = WORKERS.read().await;
    use_worker();
    let dir = test_dir("landlock");
    // A VobSub index makes its demuxer open the subtitle data next to it, `subs.sub`: a file
    // the job did not ask for, as a crafted file can make a demuxer do.
    let idx = dir.join("subs.idx");
    std::fs::write(
        &idx,
        "# VobSub index file, v7 (do not modify this line!)\nsize: 720x480\n\
         id: en, index: 0\ntimestamp: 00:00:01:000, filepos: 000000000\n",
    )
    .unwrap();
    std::fs::write(dir.join("subs.sub"), b"").unwrap();

    // Landlock's rules do not reach every filesystem (Docker Desktop's bind mounts): the worker
    // then runs unrestricted and reads subs.sub.
    let policy = jf_media::sandbox::SandboxPolicy {
        read_paths: vec![idx.clone()],
        ..Default::default()
    };
    if !jf_media::sandbox::landlock_would_enforce(&policy) {
        eprintln!("skipped: Landlock does not restrict files in {}", dir.display());
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    let in_process = probe_file_sync(&idx).expect("in-process, the demuxer reads subs.sub");
    assert_eq!(in_process.streams.len(), 1);
    // The worker may read the requested file only, so opening subs.sub fails, and so does
    // the probe.
    assert!(probe_file(&idx).await.is_none(), "the worker read subs.sub");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A log writer that keeps what it is given.
#[derive(Clone, Default)]
struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn worker_error_log_reaches_the_host_log_at_error() {
    let _workers = WORKERS.read().await;
    use_worker();
    let dir = test_dir("log-level");
    let logs = LogBuffer::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .without_time()
        .with_writer(move || writer.clone())
        .finish();
    // The test runtime has one thread, so the task that forwards the worker's log logs here too.
    let _logging = tracing::subscriber::set_default(subscriber);

    let mgr = TranscodeManager::new(dir.join("t"), HwAccel::None);
    // A job whose worker logs an error: the input does not exist.
    let started = mgr
        .start_fmp4_stream(
            "userA",
            &dir.join("missing.mkv"),
            true,
            HwAccel::None,
            None,
            None,
            None,
            None,
        )
        .await;
    if let Ok(mut rx) = started {
        while rx.recv().await.is_some() {}
    }
    wait_for(
        "the worker's error in the host log",
        Duration::from_secs(10),
        || {
            let text = String::from_utf8_lossy(&logs.0.lock().unwrap()).to_string();
            text.lines()
                .any(|l| l.trim_start().starts_with("ERROR") && l.contains("media worker: "))
        },
    )
    .await;
    let _ = std::fs::remove_dir_all(&dir);
}
