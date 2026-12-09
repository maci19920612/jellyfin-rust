use std::path::Path;

use ffmpeg_next as ffmpeg;
use serde::{Deserialize, Serialize};

use crate::probe::ensure_ffmpeg_init;

/// Port of `Jellyfin.MediaEncoding.Keyframes.KeyframeData`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct KeyframeData {
    pub total_duration: i64,
    pub keyframe_ticks: Vec<i64>,
}

/// Extract video keyframe timestamps in-process via `libavformat` packet scan.
pub async fn extract_keyframes(path: &Path) -> Option<KeyframeData> {
    let p = path.to_path_buf();
    if let Some(exe) = crate::worker::worker_executable() {
        let request = crate::worker::WorkerRequest::Keyframes { path: p };
        return crate::worker::run_for_result(&exe, request)
            .await
            .ok()
            .flatten();
    }
    tokio::task::spawn_blocking(move || extract_keyframes_sync(&p))
        .await
        .ok()
        .flatten()
}

pub(crate) fn extract_keyframes_sync(path: &Path) -> Option<KeyframeData> {
    ensure_ffmpeg_init();
    let mut ictx = crate::input::open_input(path).ok()?;
    let total_duration = ictx.duration().max(0).saturating_mul(10);
    let vid = ictx.streams().best(ffmpeg::media::Type::Video)?;
    let vid_idx = vid.index();
    let tb = vid.time_base();
    let tb_f = tb.numerator() as f64 / tb.denominator().max(1) as f64;

    let mut keyframe_ticks = Vec::new();
    for (stream, packet) in ictx.packets() {
        if stream.index() == vid_idx && packet.is_key() {
            let pts = packet.pts().or(packet.dts()).unwrap_or(0);
            let ticks = (pts as f64 * tb_f * 10_000_000.0).max(0.0) as i64;
            keyframe_ticks.push(ticks);
        }
    }

    Some(KeyframeData {
        total_duration,
        keyframe_ticks,
    })
}
