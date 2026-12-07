use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use ffmpeg_next as ffmpeg;
use jf_model::{ChapterInfo, MediaStreamInfo};
use serde::{Deserialize, Serialize};

static FFMPEG_INIT: OnceLock<()> = OnceLock::new();

pub fn ensure_ffmpeg_init() {
    FFMPEG_INIT.get_or_init(|| {
        let _ = ffmpeg::init();
        ffmpeg::log::set_level(ffmpeg::log::Level::Error);
    });
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub container: Option<String>,
    pub runtime_ticks: Option<i64>,
    pub size_bytes: Option<i64>,
    pub streams: Vec<MediaStreamInfo>,
    pub chapters: Vec<ChapterInfo>,
    pub tags: HashMap<String, String>,
}

/// Probe a media file in-process using `libavformat` and `libavcodec` (no `ffprobe` binary).
pub async fn probe_file(path: &Path) -> Option<ProbeResult> {
    let path_buf = path.to_path_buf();
    if let Some(exe) = crate::worker::worker_executable() {
        let request = crate::worker::WorkerRequest::Probe { path: path_buf };
        return crate::worker::run_for_result(&exe, request)
            .await
            .ok()
            .flatten();
    }
    tokio::task::spawn_blocking(move || probe_file_sync(&path_buf))
        .await
        .ok()
        .flatten()
}

pub fn probe_file_sync(path: &Path) -> Option<ProbeResult> {
    ensure_ffmpeg_init();
    let ictx = crate::input::open_input(path).ok()?;

    let mut result = ProbeResult {
        container: ictx
            .format()
            .name()
            .split(',')
            .next()
            .map(str::to_string),
        size_bytes: std::fs::metadata(path).ok().map(|m| m.len() as i64),
        ..Default::default()
    };

    let dur = ictx.duration();
    if dur > 0 {
        result.runtime_ticks = Some(dur.saturating_mul(10));
    }

    for (k, v) in ictx.metadata().iter() {
        result.tags.insert(k.to_ascii_lowercase(), v.to_string());
    }

    for ch in ictx.chapters() {
        let tb = ch.time_base();
        let secs = ch.start() as f64 * tb.numerator() as f64 / tb.denominator().max(1) as f64;
        let name = ch
            .metadata()
            .get("title")
            .map(str::to_string)
            .unwrap_or_else(|| format!("Chapter {}", ch.id() + 1));
        result.chapters.push(ChapterInfo {
            start_position_ticks: (secs.max(0.0) * 10_000_000.0) as i64,
            name,
        });
    }

    for stream in ictx.streams() {
        let params = stream.parameters();
        let stream_type = match params.medium() {
            ffmpeg::media::Type::Video => "Video",
            ffmpeg::media::Type::Audio => "Audio",
            ffmpeg::media::Type::Subtitle => "Subtitle",
            _ => continue,
        };

        let codec_name = Some(params.id().name().to_string());

        let (width, height, bit_rate, channels, sample_rate) = unsafe {
            let p = params.as_ptr();
            if p.is_null() {
                (None, None, None, None, None)
            } else {
                (
                    ((*p).width > 0).then_some((*p).width),
                    ((*p).height > 0).then_some((*p).height),
                    ((*p).bit_rate > 0).then_some((*p).bit_rate),
                    ((*p).ch_layout.nb_channels > 0).then_some((*p).ch_layout.nb_channels),
                    ((*p).sample_rate > 0).then_some((*p).sample_rate),
                )
            }
        };

        let mut lang = None;
        let mut title = None;
        for (k, v) in stream.metadata().iter() {
            match k.to_ascii_lowercase().as_str() {
                "language" => lang = Some(v.to_string()),
                "title" => title = Some(v.to_string()),
                _ => {}
            }
        }

        let display_title = title.clone().or_else(|| match (&codec_name, &lang) {
            (Some(c), Some(l)) => Some(format!("{} ({})", c.to_ascii_uppercase(), l)),
            (Some(c), None) => Some(c.to_ascii_uppercase()),
            _ => None,
        });

        let disp = stream.disposition();
        result.streams.push(MediaStreamInfo {
            codec: codec_name,
            stream_type: stream_type.to_string(),
            index: stream.index() as i32,
            language: lang,
            title,
            display_title,
            width,
            height,
            bit_rate,
            channels,
            sample_rate,
            is_default: disp.contains(ffmpeg::format::stream::Disposition::DEFAULT),
            is_forced: disp.contains(ffmpeg::format::stream::Disposition::FORCED),
            is_external: false,
        });
    }

    Some(result)
}
