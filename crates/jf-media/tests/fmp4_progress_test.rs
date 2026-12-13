//! `Fmp4Progress` on the server's own fMP4 output: a remux and a transcode that starts late.

mod common;

use std::process::Command;

use common::ffmpeg;
use jf_media::fmp4_progress::Fmp4Progress;
use jf_media::{HwAccel, TranscodeManager};

/// The values `Fmp4Progress` reports while the stream's bytes pass, in order.
async fn reported(mut rx: tokio::sync::mpsc::Receiver<Result<bytes::Bytes, std::io::Error>>) -> Vec<f64> {
    let mut progress = Fmp4Progress::new();
    let mut seen = Vec::new();
    while let Some(chunk) = rx.recv().await {
        if let Some(sent) = progress.push(&chunk.unwrap()) {
            seen.push(sent);
        }
    }
    seen
}

#[tokio::test]
async fn progress_follows_the_servers_fmp4_streams() {
    let dir = std::env::temp_dir().join(format!("jf-fmp4-progress-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let mkv = dir.join("six.mkv");
    // 6 s of H.264 with a keyframe every second, and AAC.
    let status = Command::new(ffmpeg())
        .args([
            "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=duration=6:size=640x360:rate=24", "-f", "lavfi",
            "-i", "sine=frequency=440:duration=6:sample_rate=48000", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "24",
            "-c:a", "aac",
        ])
        .arg(&mkv)
        .status()
        .unwrap();
    assert!(status.success());
    let mgr = TranscodeManager::new(dir.join("transcodes"), HwAccel::None);

    let remux = reported(mgr.start_fmp4_stream("", &mkv, true, HwAccel::None, None, None, None, None).await.unwrap()).await;
    assert!(remux.len() >= 4, "a value per fragment: {remux:?}");
    assert!(remux.windows(2).all(|w| w[0] < w[1]), "growing: {remux:?}");
    assert!(remux[0] <= 1.5, "the first fragment is about a second: {remux:?}");
    let end = *remux.last().unwrap();
    assert!((end - 6.0).abs() < 0.2, "the whole file: {remux:?}");

    // A transcode from 2 s starts its own timeline at 0.
    let late = reported(
        mgr.start_fmp4_stream("", &mkv, false, HwAccel::None, Some(2.0), Some(240), Some(500_000), None).await.unwrap(),
    )
    .await;
    let end = *late.last().expect("some progress");
    assert!((end - 4.0).abs() < 0.3, "4 s from 2 s on: {late:?}");

    let _ = std::fs::remove_dir_all(&dir);
}
