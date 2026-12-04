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
        if !path.is_file() {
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
    out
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
        return Ok(tokio::fs::read_to_string(path).await?);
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
        let start_secs = packet.pts().or(packet.dts()).unwrap_or(0) as f64 * time_base;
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
}
