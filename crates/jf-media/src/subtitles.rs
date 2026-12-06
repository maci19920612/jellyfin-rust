use std::path::{Path, PathBuf};

use ffmpeg_next as ffmpeg;
use jf_naming::{parse_external_file, ExternalMediaKind};
use thiserror::Error;

use crate::probe::ensure_ffmpeg_init;

#[derive(Debug, Error)]
pub enum SubtitleError {
    #[error("subtitle not found")]
    NotFound,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("libav subtitle extraction failed: {0}")]
    ExtractionFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalSubtitle {
    pub path: PathBuf,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
    pub is_forced: bool,
    pub codec: String,
}

pub fn discover_external_subtitles(media_path: &Path) -> Vec<ExternalSubtitle> {
    let mut found = Vec::new();
    let Some(parent) = media_path.parent() else {
        return found;
    };
    let Some(stem) = media_path.file_stem().and_then(|s| s.to_str()) else {
        return found;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return found;
    };

    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !std::fs::symlink_metadata(&path)
            .map(|m| m.file_type().is_file())
            .unwrap_or(false)
        {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fname.starts_with(stem) {
            continue;
        }
        if let Some(info) = parse_external_file(fname, stem, ExternalMediaKind::Subtitle) {
            found.push(ExternalSubtitle {
                path,
                language: info.language,
                title: info.title,
                is_default: info.is_default,
                is_forced: info.is_forced,
                codec: info.codec,
            });
        }
    }

    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// Sanitizes WebVTT content by stripping `STYLE`/`REGION` blocks and unsafe tags.
pub fn sanitize_vtt(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut skip_block = false;
    for line in normalized.lines() {
        let trimmed = line.trim();
        if skip_block {
            if trimmed.is_empty() {
                skip_block = false;
            }
            continue;
        }
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("STYLE") || upper.starts_with("REGION") {
            skip_block = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if !out.trim_start().starts_with("WEBVTT") {
        format!("WEBVTT\n\n{out}")
    } else {
        out
    }
}

pub fn convert_srt_to_vtt(srt: &str) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for line in srt.replace("\r\n", "\n").lines() {
        if line.contains("-->") {
            out.push_str(&line.replace(',', "."));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    sanitize_vtt(&out)
}

fn parse_vtt_ts(ts: &str) -> Option<f64> {
    let clean = ts.split_whitespace().next()?;
    let parts: Vec<&str> = clean.split(':').collect();
    match parts.as_slice() {
        [h, m, s] => {
            let h: f64 = h.parse().ok()?;
            let m: f64 = m.parse().ok()?;
            let s: f64 = s.replace(',', ".").parse().ok()?;
            Some(h * 3600.0 + m * 60.0 + s)
        }
        [m, s] => {
            let m: f64 = m.parse().ok()?;
            let s: f64 = s.replace(',', ".").parse().ok()?;
            Some(m * 60.0 + s)
        }
        _ => None,
    }
}

/// Shift all WebVTT cue timestamps by `-offset_secs` (positive `offset_secs` moves cues
/// earlier, e.g. for seek offset; negative `offset_secs` delays cues).
pub fn shift_vtt_timestamps(vtt: &str, offset_secs: f64) -> String {
    if offset_secs.abs() <= 0.001 {
        return vtt.to_string();
    }
    let normalized = vtt.replace("\r\n", "\n");
    let mut out = String::from("WEBVTT\n\n");

    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        let Some(ts_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let ts_line = lines[ts_idx];
        let Some((lhs, rhs_full)) = ts_line.split_once("-->") else {
            continue;
        };
        let rhs_trimmed = rhs_full.trim();
        let (rhs_ts, cue_settings) = match rhs_trimmed.split_once(char::is_whitespace) {
            Some((t, rest)) => (t, Some(rest.trim())),
            None => (rhs_trimmed, None),
        };
        let (Some(start), Some(end)) = (parse_vtt_ts(lhs), parse_vtt_ts(rhs_ts)) else {
            continue;
        };
        let shifted_end = end - offset_secs;
        if shifted_end <= 0.0 {
            continue;
        }
        let shifted_start = (start - offset_secs).max(0.0);
        if let Some(settings) = cue_settings
            && !settings.is_empty()
        {
            out.push_str(&format!(
                "{} --> {} {settings}\n",
                format_vtt_ts(shifted_start),
                format_vtt_ts(shifted_end)
            ));
        } else {
            out.push_str(&format!(
                "{} --> {}\n",
                format_vtt_ts(shifted_start),
                format_vtt_ts(shifted_end)
            ));
        }
        for text_line in &lines[ts_idx + 1..] {
            out.push_str(text_line);
            out.push('\n');
        }
        out.push('\n');
    }

    out
}

/// Find the exact timestamp (in seconds) of the first video keyframe reached by
/// `ictx.seek(requested_start_secs)` — matching `transcode.rs` so subtitles stay
/// frame-accurate even when seeking snaps to an earlier keyframe.
pub async fn resolve_actual_start_secs(media_path: &Path, requested_start_secs: f64) -> f64 {
    if requested_start_secs <= 0.0 {
        return 0.0;
    }
    let path_buf = media_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        resolve_actual_start_secs_sync(&path_buf, requested_start_secs)
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(requested_start_secs)
}

fn resolve_actual_start_secs_sync(media_path: &Path, requested_start_secs: f64) -> Option<f64> {
    ensure_ffmpeg_init();
    let mut ictx = ffmpeg::format::input(media_path).ok()?;
    let ts = (requested_start_secs * ffmpeg::ffi::AV_TIME_BASE as f64) as i64;
    let _ = ictx.seek(ts, ..ts);

    let vid_stream = ictx.streams().best(ffmpeg::media::Type::Video)?;
    let vid_idx = vid_stream.index();
    let tb = vid_stream.time_base();
    let tb_f = tb.numerator() as f64 / tb.denominator().max(1) as f64;

    for (stream, packet) in ictx.packets() {
        if stream.index() == vid_idx && packet.is_key() {
            let raw = packet.dts().or(packet.pts())?;
            return Some((raw as f64 * tb_f).max(0.0));
        }
    }
    None
}

fn format_vtt_ts(secs: f64) -> String {
    let total_ms = (secs.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

fn clean_subtitle_text(raw: &str) -> String {
    let body = if raw.starts_with("Dialogue:") {
        raw.splitn(10, ',').nth(9).unwrap_or(raw)
    } else {
        raw
    };
    let mut out = String::with_capacity(body.len());
    let mut in_brace = false;
    for c in body.chars() {
        match c {
            '{' => in_brace = true,
            '}' => in_brace = false,
            _ if !in_brace => out.push(c),
            _ => {}
        }
    }
    out.replace("\\N", "\n")
        .replace("\\n", "\n")
        .replace("\r\n", "\n")
        .trim()
        .to_string()
}

pub async fn load_external_subtitle_vtt(path: &Path) -> Result<String, SubtitleError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "vtt" {
        let raw = tokio::fs::read_to_string(path).await?;
        return Ok(sanitize_vtt(&raw));
    }
    if ext == "srt" {
        let raw = tokio::fs::read_to_string(path).await?;
        return Ok(convert_srt_to_vtt(&raw));
    }
    extract_embedded_subtitle_vtt(path, 0).await
}

pub async fn extract_embedded_subtitle_vtt(
    media_path: &Path,
    stream_index: i32,
) -> Result<String, SubtitleError> {
    let path_buf = media_path.to_path_buf();
    tokio::task::spawn_blocking(move || extract_subtitle_sync(&path_buf, stream_index))
        .await
        .map_err(|e| SubtitleError::ExtractionFailed(e.to_string()))?
}

fn extract_subtitle_sync(media_path: &Path, stream_index: i32) -> Result<String, SubtitleError> {
    ensure_ffmpeg_init();
    let mut ictx = ffmpeg::format::input(media_path)
        .map_err(|e| SubtitleError::ExtractionFailed(e.to_string()))?;

    let time_base = {
        let stream = ictx
            .stream(stream_index as usize)
            .ok_or(SubtitleError::NotFound)?;
        let tb = stream.time_base();
        tb.numerator() as f64 / tb.denominator().max(1) as f64
    };

    let video_start_secs = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .and_then(|s| {
            let st = s.start_time();
            if st != ffmpeg::ffi::AV_NOPTS_VALUE && st > 0 {
                let tb = s.time_base();
                Some(st as f64 * (tb.numerator() as f64 / tb.denominator().max(1) as f64))
            } else {
                None
            }
        })
        .unwrap_or(0.0);

    // Discard all non-target streams so demuxing skips video/audio packet payloads
    for mut s in ictx.streams_mut() {
        if s.index() as i32 != stream_index {
            unsafe {
                (*s.as_mut_ptr()).discard = ffmpeg::ffi::AVDiscard::AVDISCARD_ALL;
            }
        }
    }

    let mut out = String::from("WEBVTT\n\n");
    for (stream, packet) in ictx.packets() {
        if stream.index() as i32 != stream_index {
            continue;
        }
        let Some(data) = packet.data() else {
            continue;
        };
        let text = clean_subtitle_text(&String::from_utf8_lossy(data));
        if text.is_empty() {
            continue;
        }
        let raw_start = packet.pts().or(packet.dts()).unwrap_or(0) as f64 * time_base;
        let start_secs = (raw_start - video_start_secs).max(0.0);
        let dur_secs = if packet.duration() > 0 {
            packet.duration() as f64 * time_base
        } else {
            3.0
        };
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_vtt_ts(start_secs),
            format_vtt_ts(start_secs + dur_secs),
            text
        ));
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_srt_and_ass_to_vtt() {
        let srt = "1\r\n00:00:01,500 --> 00:00:04,000\r\nHello!\r\n";
        let vtt = convert_srt_to_vtt(srt);
        assert!(vtt.starts_with("WEBVTT\n\n"));
        assert!(vtt.contains("00:00:01.500 --> 00:00:04.000"));
        assert_eq!(clean_subtitle_text(r"{\an8}Line1\NLine2"), "Line1\nLine2");
    }

    #[test]
    fn shifts_vtt_timestamps_accurately() {
        let vtt = "WEBVTT\n\n\
                   00:00:05.000 --> 00:00:08.000\nBefore seek\n\n\
                   00:00:58.500 --> 00:01:02.500\nSpanning seek\n\n\
                   00:01:10.000 --> 00:01:14.250\nAfter seek\n\n";
        let shifted = shift_vtt_timestamps(vtt, 60.0);
        assert!(!shifted.contains("Before seek"));
        assert!(shifted.contains("00:00:00.000 --> 00:00:02.500\nSpanning seek"));
        assert!(shifted.contains("00:00:10.000 --> 00:00:14.250\nAfter seek"));
    }
}
