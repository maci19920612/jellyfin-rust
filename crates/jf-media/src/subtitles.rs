use std::path::{Path, PathBuf};

use ffmpeg_next as ffmpeg;
use jf_naming::{parse_external_file, ExternalMediaKind};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::AsyncReadExt;

use crate::probe::ensure_ffmpeg_init;

/// Maximum size for a text subtitle file or extracted subtitle stream (64 MiB).
pub const MAX_SUBTITLE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleFormat {
    #[default]
    Vtt,
    Srt,
    Ass,
    Ssa,
}

impl SubtitleFormat {
    /// Parses a requested subtitle format name (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "vtt" | "webvtt" => Some(Self::Vtt),
            "srt" | "subrip" => Some(Self::Srt),
            "ass" => Some(Self::Ass),
            "ssa" => Some(Self::Ssa),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vtt => "vtt",
            Self::Srt => "srt",
            Self::Ass => "ass",
            Self::Ssa => "ssa",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Vtt => "text/vtt; charset=utf-8",
            Self::Srt => "application/x-subrip; charset=utf-8",
            Self::Ass | Self::Ssa => "text/x-ssa; charset=utf-8",
        }
    }
}

/// Serializable result of extracting an embedded subtitle in a media worker so
/// structured errors (not-found, unsupported format, too large) survive IPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum ExtractOutcome {
    Ok(String),
    NotFound,
    UnsupportedFormat(String),
    TooLarge(u64),
}

#[derive(Debug, Error)]
pub enum SubtitleError {
    #[error("subtitle not found")]
    NotFound,
    #[error("{0}")]
    UnsupportedFormat(String),
    #[error("subtitle exceeds maximum size of {0} bytes")]
    TooLarge(u64),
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
    if !offset_secs.is_finite() || offset_secs.abs() <= 0.001 {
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
    if let Some(exe) = crate::worker::worker_executable() {
        let request = crate::worker::WorkerRequest::ResolveStart {
            path: path_buf,
            secs: requested_start_secs,
        };
        return crate::worker::run_for_result::<Option<f64>>(&exe, request)
            .await
            .ok()
            .flatten()
            .unwrap_or(requested_start_secs);
    }
    tokio::task::spawn_blocking(move || {
        resolve_actual_start_secs_sync(&path_buf, requested_start_secs)
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(requested_start_secs)
}

pub(crate) fn resolve_actual_start_secs_sync(media_path: &Path, requested_start_secs: f64) -> Option<f64> {
    ensure_ffmpeg_init();
    let mut ictx = crate::input::open_input(media_path).ok()?;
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

/// Sanitizes ASS/SSA content for untrusted inputs: normalizes line endings,
/// strips NUL bytes, and removes embedded `[Fonts]`/`[Graphics]` binary sections
/// while preserving `[Script Info]`, styles, and dialogue override tags (`\pos`, `\an`, etc.).
pub fn sanitize_ass(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "");
    let mut out = String::with_capacity(normalized.len());
    let mut skip_section = false;
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let section = trimmed[1..trimmed.len() - 1].trim().to_ascii_lowercase();
            skip_section = matches!(section.as_str(), "fonts" | "graphics");
            if skip_section {
                continue;
            }
        }
        if !skip_section {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Normalizes line endings and strips NUL bytes for SRT content.
pub fn sanitize_srt(raw: &str) -> String {
    raw.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "")
}

/// Converts WebVTT content to SRT, stripping `STYLE`/`REGION`/`NOTE` blocks and cue settings.
pub fn convert_vtt_to_srt(vtt: &str) -> String {
    let cleaned = sanitize_vtt(vtt).replace('\r', "").replace('\0', "");
    let mut out = String::with_capacity(cleaned.len());
    let mut idx = 1usize;

    for block in cleaned.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        if lines
            .first()
            .is_some_and(|l| l.trim_start().starts_with("NOTE"))
        {
            continue;
        }
        let Some(ts_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let Some((lhs, rhs_full)) = lines[ts_idx].split_once("-->") else {
            continue;
        };
        let Some(rhs_ts) = rhs_full.split_whitespace().next() else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_vtt_ts(lhs), parse_vtt_ts(rhs_ts)) else {
            continue;
        };
        let text_lines = &lines[ts_idx + 1..];
        if text_lines.iter().all(|l| l.trim().is_empty()) {
            continue;
        }
        out.push_str(&format!(
            "{idx}\n{} --> {}\n",
            format_srt_ts(start),
            format_srt_ts(end)
        ));
        for text_line in text_lines {
            out.push_str(text_line);
            out.push('\n');
        }
        out.push('\n');
        idx += 1;
    }

    out
}

/// Shifts all SRT cue timestamps by `-offset_secs` (positive moves earlier,
/// negative delays), dropping fully elapsed cues and renumbering from 1.
pub fn shift_srt_timestamps(srt: &str, offset_secs: f64) -> String {
    if !offset_secs.is_finite() || offset_secs.abs() <= 0.001 {
        return srt.to_string();
    }
    let normalized = srt.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut idx = 1usize;

    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        let Some(ts_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let Some((lhs, rhs_full)) = lines[ts_idx].split_once("-->") else {
            continue;
        };
        let Some(rhs_ts) = rhs_full.split_whitespace().next() else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_vtt_ts(lhs), parse_vtt_ts(rhs_ts)) else {
            continue;
        };
        let shifted_end = end - offset_secs;
        if shifted_end <= 0.0 {
            continue;
        }
        let shifted_start = (start - offset_secs).max(0.0);
        out.push_str(&format!(
            "{idx}\n{} --> {}\n",
            format_srt_ts(shifted_start),
            format_srt_ts(shifted_end)
        ));
        for text_line in &lines[ts_idx + 1..] {
            out.push_str(text_line);
            out.push('\n');
        }
        out.push('\n');
        idx += 1;
    }

    out
}

/// Shifts all ASS/SSA `Dialogue:` event timestamps by `-offset_secs` (positive
/// moves earlier, negative delays), dropping fully elapsed events and preserving
/// headers, styles, positions, override tags, and dialogue text verbatim.
pub fn shift_ass_timestamps(ass: &str, offset_secs: f64) -> String {
    if !offset_secs.is_finite() || offset_secs.abs() <= 0.001 {
        return ass.to_string();
    }
    let normalized = ass.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut in_events = false;
    let mut start_col = 1usize;
    let mut end_col = 2usize;

    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_events = trimmed[1..trimmed.len() - 1]
                .trim()
                .eq_ignore_ascii_case("events");
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if in_events && let Some(rest) = trimmed.strip_prefix("Format:") {
            let cols: Vec<String> = rest
                .split(',')
                .map(|c| c.trim().to_ascii_lowercase())
                .collect();
            if let Some(i) = cols.iter().position(|c| c == "start") {
                start_col = i;
            }
            if let Some(i) = cols.iter().position(|c| c == "end") {
                end_col = i;
            }
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if let Some(shifted_line) = shift_ass_dialogue_line(line, start_col, end_col, offset_secs) {
            match shifted_line {
                Some(s) => {
                    out.push_str(&s);
                    out.push('\n');
                }
                None => {} // Cue ended before 0:00:00.00; drop it.
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }

    out
}

/// Returns `None` if `line` is not a parseable `Dialogue:` line, `Some(None)` if
/// the shifted cue ended at or before 0, or `Some(Some(new_line))` with only the
/// `Start` and `End` field spans replaced.
fn shift_ass_dialogue_line(
    line: &str,
    start_col: usize,
    end_col: usize,
    offset_secs: f64,
) -> Option<Option<String>> {
    let prefix_len = "Dialogue:".len();
    let head = line.get(..prefix_len)?;
    if !head.eq_ignore_ascii_case("Dialogue:") {
        return None;
    }
    let max_col = start_col.max(end_col);
    // Find (start_byte, end_byte) of fields 0..=max_col relative to `line`.
    let mut ranges = Vec::with_capacity(max_col + 1);
    let mut field_start = prefix_len;
    for (rel_idx, ch) in line[prefix_len..].char_indices() {
        if ch == ',' {
            let abs_idx = prefix_len + rel_idx;
            ranges.push((field_start, abs_idx));
            field_start = abs_idx + 1;
            if ranges.len() > max_col {
                break;
            }
        }
    }
    if ranges.len() <= max_col {
        ranges.push((field_start, line.len()));
    }
    let (s0, s1) = *ranges.get(start_col)?;
    let (e0, e1) = *ranges.get(end_col)?;
    let start_secs = parse_vtt_ts(line[s0..s1].trim())?;
    let end_secs = parse_vtt_ts(line[e0..e1].trim())?;

    let shifted_end = end_secs - offset_secs;
    if shifted_end <= 0.0 {
        return Some(None);
    }
    let shifted_start = (start_secs - offset_secs).max(0.0);

    let new_start = format_ass_ts(shifted_start);
    let new_end = format_ass_ts(shifted_end);

    // Preserve any whitespace immediately inside the field boundaries.
    let trim_span = |a: usize, b: usize| -> (usize, usize) {
        let slice = &line[a..b];
        let lead = slice.len() - slice.trim_start().len();
        let trail = slice.len() - slice.trim_end().len();
        (a + lead, b - trail)
    };
    let (ts0, ts1) = trim_span(s0, s1);
    let (te0, te1) = trim_span(e0, e1);

    let mut replaced = String::with_capacity(line.len() + 4);
    if ts1 <= te0 {
        replaced.push_str(&line[..ts0]);
        replaced.push_str(&new_start);
        replaced.push_str(&line[ts1..te0]);
        replaced.push_str(&new_end);
        replaced.push_str(&line[te1..]);
    } else if te1 <= ts0 {
        replaced.push_str(&line[..te0]);
        replaced.push_str(&new_end);
        replaced.push_str(&line[te1..ts0]);
        replaced.push_str(&new_start);
        replaced.push_str(&line[ts1..]);
    } else {
        return None;
    }
    Some(Some(replaced))
}

/// Shifts timestamps in any supported subtitle format.
pub fn shift_subtitle_timestamps(
    content: &str,
    format: SubtitleFormat,
    offset_secs: f64,
) -> String {
    match format {
        SubtitleFormat::Vtt => shift_vtt_timestamps(content, offset_secs),
        SubtitleFormat::Srt => shift_srt_timestamps(content, offset_secs),
        SubtitleFormat::Ass | SubtitleFormat::Ssa => shift_ass_timestamps(content, offset_secs),
    }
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

fn format_srt_ts(secs: f64) -> String {
    let total_ms = (secs.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

fn format_ass_ts(secs: f64) -> String {
    let total_cs = (secs.max(0.0) * 100.0).round() as u64;
    let cs = total_cs % 100;
    let total_s = total_cs / 100;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h}:{m:02}:{s:02}.{cs:02}")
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

/// Decodes raw subtitle bytes supporting UTF-8 (with or without BOM),
/// UTF-16 LE/BE with BOM, and Windows-1252 / ISO-8859-1 fallback.
pub fn decode_subtitle_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 2 {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    // ISO-8859-1 / Latin-1 fallback (never fails on legacy non-UTF-8 subtitle files)
    bytes.iter().map(|&b| b as char).collect()
}

/// Applies a user-selected vertical subtitle position (`"top"` or `"bottom"`)
/// to every WebVTT cue by injecting/replacing the `line:` cue setting.
pub fn apply_vtt_position(vtt: &str, position: &str) -> String {
    let line_setting = match position.trim().to_ascii_lowercase().as_str() {
        "top" => "line:6%",
        "bottom" => "line:90%",
        _ => return vtt.to_string(),
    };
    let normalized = vtt.replace("\r\n", "\n");
    let mut out = String::with_capacity(normalized.len() + 64);
    for line in normalized.lines() {
        if line.contains("-->")
            && let Some((lhs, rhs_full)) = line.split_once("-->")
        {
            let rhs_trimmed = rhs_full.trim();
            let mut parts = rhs_trimmed.split_whitespace();
            if let Some(end_ts) = parts.next() {
                let other_settings: Vec<&str> = parts
                    .filter(|tok| !tok.to_ascii_lowercase().starts_with("line:"))
                    .collect();
                out.push_str(lhs.trim());
                out.push_str(" --> ");
                out.push_str(end_ts);
                out.push(' ');
                out.push_str(line_setting);
                for s in other_settings {
                    out.push(' ');
                    out.push_str(s);
                }
                out.push('\n');
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

/// Converts ASS / SSA subtitle files (`[Events]` `Dialogue:` lines) to WebVTT.
pub fn convert_ass_to_vtt(raw: &str) -> String {
    let mut out = String::from("WEBVTT\n\n");
    let mut start_idx = 1usize;
    let mut end_idx = 2usize;
    let mut text_idx = 9usize;

    for line in raw.replace("\r\n", "\n").lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Format:") {
            let cols: Vec<String> = rest
                .split(',')
                .map(|c| c.trim().to_ascii_lowercase())
                .collect();
            if let Some(i) = cols.iter().position(|c| c == "start") {
                start_idx = i;
            }
            if let Some(i) = cols.iter().position(|c| c == "end") {
                end_idx = i;
            }
            if let Some(i) = cols.iter().position(|c| c == "text") {
                text_idx = i;
            }
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("Dialogue:") else {
            continue;
        };
        let fields: Vec<&str> = rest.splitn(text_idx + 1, ',').collect();
        if fields.len() <= text_idx {
            continue;
        }
        let Some(start) = parse_vtt_ts(fields[start_idx].trim()) else {
            continue;
        };
        let Some(end) = parse_vtt_ts(fields[end_idx].trim()) else {
            continue;
        };
        let text = clean_subtitle_text(fields[text_idx]);
        if text.is_empty() || end <= start {
            continue;
        }
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_vtt_ts(start),
            format_vtt_ts(end),
            text
        ));
    }
    out
}

/// Converts YouTube `.sbv` (`H:MM:SS.mmm,H:MM:SS.mmm`) subtitles to WebVTT.
pub fn convert_sbv_to_vtt(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let mut out = String::from("WEBVTT\n\n");
    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        let Some(first) = lines.first() else {
            continue;
        };
        let Some((lhs, rhs)) = first.split_once(',') else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_vtt_ts(lhs.trim()), parse_vtt_ts(rhs.trim())) else {
            continue;
        };
        let text = lines[1..].join("\n").trim().to_string();
        if text.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_vtt_ts(start),
            format_vtt_ts(end),
            text
        ));
    }
    out
}

/// Converts MicroDVD (`{start}{end}text`) or SubViewer (`HH:MM:SS.cc,HH:MM:SS.cc`) `.sub` files to WebVTT.
pub fn convert_sub_to_vtt(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let mut out = String::from("WEBVTT\n\n");

    let is_microdvd = normalized
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .is_some_and(|l| l.starts_with('{') && l.contains("}{"));

    if is_microdvd {
        let mut fps = 23.976_f64;
        for line in normalized.lines() {
            let trimmed = line.trim();
            let Some(rest) = trimmed.strip_prefix('{') else {
                continue;
            };
            let Some((s_str, rest2)) = rest.split_once("}{") else {
                continue;
            };
            let Some((e_str, text_raw)) = rest2.split_once('}') else {
                continue;
            };
            let (Ok(sf), Ok(ef)) = (s_str.parse::<u64>(), e_str.parse::<u64>()) else {
                continue;
            };
            if sf <= 1 && ef <= 1 {
                if let Ok(parsed_fps) = text_raw.trim().parse::<f64>()
                    && (10.0..=120.0).contains(&parsed_fps)
                {
                    fps = parsed_fps;
                    continue;
                }
            }
            let text = clean_subtitle_text(&text_raw.replace('|', "\n"));
            if text.is_empty() || ef <= sf {
                continue;
            }
            out.push_str(&format!(
                "{} --> {}\n{}\n\n",
                format_vtt_ts(sf as f64 / fps),
                format_vtt_ts(ef as f64 / fps),
                text
            ));
        }
        return out;
    }

    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if lines.len() < 2 {
            continue;
        }
        let Some((lhs, rhs)) = lines[0].split_once(',') else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_vtt_ts(lhs.trim()), parse_vtt_ts(rhs.trim())) else {
            continue;
        };
        let text = lines[1..]
            .join("\n")
            .replace("[br]", "\n")
            .replace("[BR]", "\n");
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_vtt_ts(start),
            format_vtt_ts(end),
            text
        ));
    }
    out
}

/// Converts SAMI (`.smi` / `.sami`) subtitles to WebVTT.
pub fn convert_sami_to_vtt(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let lower = normalized.to_ascii_lowercase();
    let mut cues: Vec<(f64, String)> = Vec::new();

    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("<sync") {
        let tag_start = pos + rel;
        let Some(tag_end_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + tag_end_rel;
        let tag = &lower[tag_start..tag_end];
        let start_ms = tag.split("start=").nth(1).and_then(|rest| {
            let digits: String = rest
                .trim_start_matches(['"', '\'', ' '])
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            digits.parse::<u64>().ok()
        });

        let body_start = tag_end + 1;
        let next_sync = lower[body_start..]
            .find("<sync")
            .map(|r| body_start + r)
            .unwrap_or(normalized.len());

        if let Some(ms) = start_ms {
            let body_raw = &normalized[body_start..next_sync];
            let with_breaks = body_raw
                .replace("<br>", "\n")
                .replace("<BR>", "\n")
                .replace("<br/>", "\n")
                .replace("<br />", "\n");
            let text = strip_html_tags(&with_breaks)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            cues.push((ms as f64 / 1000.0, text));
        }
        pos = next_sync;
    }

    let mut out = String::from("WEBVTT\n\n");
    for i in 0..cues.len() {
        let (start, ref text) = cues[i];
        if text.is_empty() {
            continue;
        }
        let end = cues
            .get(i + 1)
            .map(|(next_start, _)| *next_start)
            .unwrap_or(start + 4.0)
            .max(start + 0.5);
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_vtt_ts(start),
            format_vtt_ts(end),
            text
        ));
    }
    out
}

fn parse_ttml_ts(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if let Some(v) = s.strip_suffix("ms") {
        return v.trim().parse::<f64>().ok().map(|ms| ms / 1000.0);
    }
    if let Some(v) = s.strip_suffix('s') {
        return v.trim().parse::<f64>().ok();
    }
    if let Some(v) = s.strip_suffix('t') {
        return v.trim().parse::<f64>().ok().map(|t| t / 10_000_000.0);
    }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() == 4 {
        let h: f64 = parts[0].parse().ok()?;
        let m: f64 = parts[1].parse().ok()?;
        let sec: f64 = parts[2].parse().ok()?;
        let frames: f64 = parts[3].parse().ok()?;
        return Some(h * 3600.0 + m * 60.0 + sec + frames / 24.0);
    }
    parse_vtt_ts(s)
}

fn extract_xml_attr(tag: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    if let Some(idx) = tag.find(&needle) {
        let rest = &tag[idx + needle.len()..];
        if let Some(end) = rest.find('"') {
            return Some(rest[..end].to_string());
        }
    }
    let needle_sq = format!("{attr}='");
    if let Some(idx) = tag.find(&needle_sq) {
        let rest = &tag[idx + needle_sq.len()..];
        if let Some(end) = rest.find('\'') {
            return Some(rest[..end].to_string());
        }
    }
    None
}

/// Converts TTML / DFXP (`.ttml` / `.dfxp`) XML subtitles to WebVTT.
pub fn convert_ttml_to_vtt(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let lower = normalized.to_ascii_lowercase();
    let mut out = String::from("WEBVTT\n\n");

    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("<p ") {
        let p_start = pos + rel;
        let Some(tag_end_rel) = lower[p_start..].find('>') else {
            break;
        };
        let tag_end = p_start + tag_end_rel;
        let tag_str = &normalized[p_start..tag_end];
        let body_start = tag_end + 1;
        let Some(p_close_rel) = lower[body_start..].find("</p>") else {
            break;
        };
        let body_end = body_start + p_close_rel;

        if let Some(begin_s) = extract_xml_attr(tag_str, "begin")
            && let Some(start) = parse_ttml_ts(&begin_s)
        {
            let end = extract_xml_attr(tag_str, "end")
                .and_then(|e| parse_ttml_ts(&e))
                .or_else(|| {
                    extract_xml_attr(tag_str, "dur")
                        .and_then(|d| parse_ttml_ts(&d))
                        .map(|d| start + d)
                })
                .unwrap_or(start + 3.0);
            let body = normalized[body_start..body_end]
                .replace("<br/>", "\n")
                .replace("<br />", "\n")
                .replace("<br>", "\n");
            let text = strip_html_tags(&body)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            if !text.is_empty() && end > start {
                out.push_str(&format!(
                    "{} --> {}\n{}\n\n",
                    format_vtt_ts(start),
                    format_vtt_ts(end),
                    text
                ));
            }
        }
        pos = body_end + 4;
    }
    out
}

/// Converts LRC (`[MM:SS.xx]Text`) timestamped subtitles/lyrics to WebVTT.
pub fn convert_lrc_to_vtt(raw: &str) -> String {
    let mut cues: Vec<(f64, String)> = Vec::new();
    for line in raw.replace("\r\n", "\n").lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('[') else {
            continue;
        };
        let Some((ts_str, text)) = rest.split_once(']') else {
            continue;
        };
        let Some(start) = parse_vtt_ts(ts_str.trim()) else {
            continue;
        };
        let text = text.trim().to_string();
        if !text.is_empty() {
            cues.push((start, text));
        }
    }
    let mut out = String::from("WEBVTT\n\n");
    for i in 0..cues.len() {
        let (start, ref text) = cues[i];
        let end = cues
            .get(i + 1)
            .map(|(next_s, _)| *next_s)
            .unwrap_or(start + 4.0)
            .max(start + 0.5);
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_vtt_ts(start),
            format_vtt_ts(end),
            text
        ));
    }
    out
}

async fn read_subtitle_file(path: &Path) -> Result<String, SubtitleError> {
    let file = tokio::fs::File::open(path).await?;
    let meta = file.metadata().await?;
    if meta.len() > MAX_SUBTITLE_BYTES {
        return Err(SubtitleError::TooLarge(MAX_SUBTITLE_BYTES));
    }
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_SUBTITLE_BYTES) as usize);
    file.take(MAX_SUBTITLE_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_SUBTITLE_BYTES {
        return Err(SubtitleError::TooLarge(MAX_SUBTITLE_BYTES));
    }
    Ok(decode_subtitle_bytes(&bytes).replace('\0', ""))
}

pub async fn load_external_subtitle(
    path: &Path,
    format: SubtitleFormat,
) -> Result<String, SubtitleError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "mks" {
        return extract_embedded_subtitle(path, 0, format).await;
    }
    if matches!(ext.as_str(), "sup" | "idx" | "pgs" | "pgssub" | "vobsub") {
        return Err(SubtitleError::UnsupportedFormat(format!(
            "Cannot convert graphical .{ext} subtitle to {}",
            format.as_str()
        )));
    }
    let is_known_text = matches!(
        ext.as_str(),
        "vtt" | "srt" | "ass" | "ssa" | "sbv" | "sub" | "smi" | "sami" | "ttml" | "dfxp" | "lrc"
    );
    if !is_known_text {
        return extract_embedded_subtitle(path, 0, format).await;
    }
    let raw = read_subtitle_file(path).await?;
    match format {
        SubtitleFormat::Ass | SubtitleFormat::Ssa => match ext.as_str() {
            "ass" | "ssa" => Ok(sanitize_ass(&raw)),
            _ => Err(SubtitleError::UnsupportedFormat(format!(
                "Cannot convert .{ext} subtitle to {}",
                format.as_str()
            ))),
        },
        SubtitleFormat::Srt => match ext.as_str() {
            "srt" => Ok(sanitize_srt(&raw)),
            "vtt" => Ok(convert_vtt_to_srt(&raw)),
            "ass" | "ssa" => Ok(convert_vtt_to_srt(&convert_ass_to_vtt(&raw))),
            "sbv" => Ok(convert_vtt_to_srt(&convert_sbv_to_vtt(&raw))),
            "sub" => Ok(convert_vtt_to_srt(&convert_sub_to_vtt(&raw))),
            "smi" | "sami" => Ok(convert_vtt_to_srt(&convert_sami_to_vtt(&raw))),
            "ttml" | "dfxp" => Ok(convert_vtt_to_srt(&convert_ttml_to_vtt(&raw))),
            "lrc" => Ok(convert_vtt_to_srt(&convert_lrc_to_vtt(&raw))),
            _ => Err(SubtitleError::UnsupportedFormat(format!(
                "Cannot convert .{ext} subtitle to srt"
            ))),
        },
        SubtitleFormat::Vtt => match ext.as_str() {
            "vtt" => Ok(sanitize_vtt(&raw)),
            "srt" => Ok(convert_srt_to_vtt(&raw)),
            "ass" | "ssa" => Ok(convert_ass_to_vtt(&raw)),
            "sbv" => Ok(convert_sbv_to_vtt(&raw)),
            "sub" => Ok(convert_sub_to_vtt(&raw)),
            "smi" | "sami" => Ok(convert_sami_to_vtt(&raw)),
            "ttml" | "dfxp" => Ok(convert_ttml_to_vtt(&raw)),
            "lrc" => Ok(convert_lrc_to_vtt(&raw)),
            _ => Err(SubtitleError::UnsupportedFormat(format!(
                "Cannot convert .{ext} subtitle to vtt"
            ))),
        },
    }
}

pub async fn load_external_subtitle_vtt(path: &Path) -> Result<String, SubtitleError> {
    load_external_subtitle(path, SubtitleFormat::Vtt).await
}

pub async fn extract_embedded_subtitle(
    media_path: &Path,
    stream_index: i32,
    format: SubtitleFormat,
) -> Result<String, SubtitleError> {
    let path_buf = media_path.to_path_buf();
    if let Some(exe) = crate::worker::worker_executable() {
        let request = crate::worker::WorkerRequest::ExtractSubtitle {
            path: path_buf,
            stream_index,
            format,
        };
        let outcome = crate::worker::run_for_result::<ExtractOutcome>(&exe, request)
            .await
            .map_err(SubtitleError::ExtractionFailed)?;
        return match outcome {
            ExtractOutcome::Ok(text) => Ok(text),
            ExtractOutcome::NotFound => Err(SubtitleError::NotFound),
            ExtractOutcome::UnsupportedFormat(msg) => Err(SubtitleError::UnsupportedFormat(msg)),
            ExtractOutcome::TooLarge(max) => Err(SubtitleError::TooLarge(max)),
        };
    }
    tokio::task::spawn_blocking(move || extract_subtitle_sync(&path_buf, stream_index, format))
        .await
        .map_err(|e| SubtitleError::ExtractionFailed(e.to_string()))?
}

pub async fn extract_embedded_subtitle_vtt(
    media_path: &Path,
    stream_index: i32,
) -> Result<String, SubtitleError> {
    extract_embedded_subtitle(media_path, stream_index, SubtitleFormat::Vtt).await
}

fn is_graphical_subtitle_codec(codec_id: ffmpeg::codec::Id) -> bool {
    matches!(
        codec_id,
        ffmpeg::codec::Id::HDMV_PGS_SUBTITLE
            | ffmpeg::codec::Id::DVD_SUBTITLE
            | ffmpeg::codec::Id::DVB_SUBTITLE
            | ffmpeg::codec::Id::XSUB
    )
}

fn ass_extradata_header(params: &ffmpeg::codec::Parameters, is_ssa: bool) -> String {
    let raw = unsafe {
        let ptr = params.as_ptr();
        let data = (*ptr).extradata;
        let size = (*ptr).extradata_size;
        if !data.is_null() && size > 0 && (size as u64) <= MAX_SUBTITLE_BYTES {
            let slice = std::slice::from_raw_parts(data, size as usize);
            String::from_utf8_lossy(slice).into_owned()
        } else {
            String::new()
        }
    };
    let mut header = sanitize_ass(&raw);
    if header.trim().is_empty() {
        if is_ssa {
            header = "[Script Info]\nScriptType: v4.00\n\n[V4 Styles]\n\
                Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, TertiaryColour, BackColour, Bold, Italic, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, AlphaLevel, Encoding\n\
                Style: Default,Arial,20,16777215,65535,65535,0,-1,0,1,2,1,2,10,10,10,0,1\n\n\
                [Events]\nFormat: Marked, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
                .to_string();
        } else {
            header = "[Script Info]\nScriptType: v4.00+\n\n[V4+ Styles]\n\
                Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
                Style: Default,Arial,20,&H00FFFFFF,&H0000FFFF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,10,10,10,1\n\n\
                [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
                .to_string();
        }
    } else {
        if !header.ends_with('\n') {
            header.push('\n');
        }
        let lower = header.to_ascii_lowercase();
        if !lower.contains("[events]") {
            header.push_str("\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
        }
    }
    header
}

fn format_embedded_ass_packet(data: &[u8], start_secs: f64, end_secs: f64) -> Option<String> {
    let raw = String::from_utf8_lossy(data);
    let cleaned = raw.trim_matches(|c| c == '\0' || c == '\r' || c == '\n');
    if cleaned.is_empty() {
        return None;
    }
    if cleaned
        .get(.."Dialogue:".len())
        .is_some_and(|head| head.eq_ignore_ascii_case("Dialogue:"))
    {
        return Some(format!("{}\n", cleaned.replace(['\r', '\n', '\0'], "")));
    }
    // Matroska ASS/SSA packet layout:
    // ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text
    let (_, after_order) = cleaned.split_once(',')?;
    let (layer, rest) = after_order.split_once(',')?;
    Some(format!(
        "Dialogue: {},{},{},{}\n",
        layer.trim(),
        format_ass_ts(start_secs),
        format_ass_ts(end_secs),
        rest.replace(['\r', '\n', '\0'], "")
    ))
}

pub(crate) fn extract_subtitle_sync(
    media_path: &Path,
    stream_index: i32,
    format: SubtitleFormat,
) -> Result<String, SubtitleError> {
    if stream_index < 0 {
        return Err(SubtitleError::NotFound);
    }
    ensure_ffmpeg_init();
    let mut ictx = crate::input::open_input(media_path)
        .map_err(|e| SubtitleError::ExtractionFailed(e.to_string()))?;

    let (time_base, codec_id, ass_header) = {
        let stream = ictx
            .stream(stream_index as usize)
            .ok_or(SubtitleError::NotFound)?;
        let params = stream.parameters();
        let codec_id = params.id();
        if is_graphical_subtitle_codec(codec_id) {
            return Err(SubtitleError::UnsupportedFormat(format!(
                "Cannot convert graphical subtitle track ({}) to {}",
                codec_id.name(),
                format.as_str()
            )));
        }
        if matches!(format, SubtitleFormat::Ass | SubtitleFormat::Ssa)
            && !matches!(codec_id, ffmpeg::codec::Id::ASS | ffmpeg::codec::Id::SSA)
        {
            return Err(SubtitleError::UnsupportedFormat(format!(
                "Cannot convert embedded {} subtitle track to {}",
                codec_id.name(),
                format.as_str()
            )));
        }
        let tb = stream.time_base();
        let header = if matches!(format, SubtitleFormat::Ass | SubtitleFormat::Ssa) {
            Some(ass_extradata_header(
                &params,
                codec_id == ffmpeg::codec::Id::SSA,
            ))
        } else {
            None
        };
        (
            tb.numerator() as f64 / tb.denominator().max(1) as f64,
            codec_id,
            header,
        )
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

    let mut out = match format {
        SubtitleFormat::Ass | SubtitleFormat::Ssa => ass_header.unwrap_or_default(),
        SubtitleFormat::Vtt => String::from("WEBVTT\n\n"),
        SubtitleFormat::Srt => String::new(),
    };
    let mut srt_idx = 1usize;

    for (stream, packet) in ictx.packets() {
        if stream.index() as i32 != stream_index {
            continue;
        }
        let Some(data) = packet.data() else {
            continue;
        };
        let raw_start = packet.pts().or(packet.dts()).unwrap_or(0) as f64 * time_base;
        let start_secs = (raw_start - video_start_secs).max(0.0);
        let dur_secs = if packet.duration() > 0 {
            packet.duration() as f64 * time_base
        } else {
            3.0
        };
        let end_secs = start_secs + dur_secs;

        match format {
            SubtitleFormat::Ass | SubtitleFormat::Ssa => {
                if let Some(line) = format_embedded_ass_packet(data, start_secs, end_secs) {
                    out.push_str(&line);
                }
            }
            SubtitleFormat::Srt | SubtitleFormat::Vtt => {
                let raw_text = if codec_id == ffmpeg::codec::Id::MOV_TEXT && data.len() >= 2 {
                    let text_len = u16::from_be_bytes([data[0], data[1]]) as usize;
                    let slice = data.get(2..2 + text_len).unwrap_or(&data[2..]);
                    String::from_utf8_lossy(slice).into_owned()
                } else {
                    let s = String::from_utf8_lossy(data).into_owned();
                    if matches!(codec_id, ffmpeg::codec::Id::ASS | ffmpeg::codec::Id::SSA)
                        && !s.starts_with("Dialogue:")
                    {
                        s.splitn(9, ',').nth(8).unwrap_or(&s).to_string()
                    } else {
                        s
                    }
                };
                let text = if format == SubtitleFormat::Srt
                    && matches!(
                        codec_id,
                        ffmpeg::codec::Id::SUBRIP | ffmpeg::codec::Id::TEXT
                    )
                {
                    sanitize_srt(&raw_text).trim().to_string()
                } else {
                    clean_subtitle_text(&raw_text.replace('\0', ""))
                };
                if text.is_empty() {
                    continue;
                }
                if format == SubtitleFormat::Srt {
                    out.push_str(&format!(
                        "{srt_idx}\n{} --> {}\n{}\n\n",
                        format_srt_ts(start_secs),
                        format_srt_ts(end_secs),
                        text
                    ));
                    srt_idx += 1;
                } else {
                    out.push_str(&format!(
                        "{} --> {}\n{}\n\n",
                        format_vtt_ts(start_secs),
                        format_vtt_ts(end_secs),
                        text
                    ));
                }
            }
        }
        if out.len() as u64 > MAX_SUBTITLE_BYTES {
            return Err(SubtitleError::TooLarge(MAX_SUBTITLE_BYTES));
        }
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

    #[test]
    fn converts_all_popular_subtitle_formats_and_positions() {
        let ass = "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.50,0:00:04.25,Default,,0,0,0,,{\\an8}Hello\\NWorld\n";
        let ass_vtt = convert_ass_to_vtt(ass);
        assert!(ass_vtt.contains("00:00:01.500 --> 00:00:04.250\nHello\nWorld"));

        let sbv = "0:00:02.000,0:00:05.500\nYouTube line\n\n";
        let sbv_vtt = convert_sbv_to_vtt(sbv);
        assert!(sbv_vtt.contains("00:00:02.000 --> 00:00:05.500\nYouTube line"));

        let microdvd = "{1}{1}25.000\n{25}{75}First|Second\n";
        let md_vtt = convert_sub_to_vtt(microdvd);
        assert!(md_vtt.contains("00:00:01.000 --> 00:00:03.000\nFirst\nSecond"));

        let subviewer = "00:00:01.00,00:00:03.50\nHello[br]There\n\n";
        let sv_vtt = convert_sub_to_vtt(subviewer);
        assert!(sv_vtt.contains("00:00:01.000 --> 00:00:03.500\nHello\nThere"));

        let sami = "<SAMI><BODY><SYNC Start=1500><P>Line 1<br>Line 2</P><SYNC Start=4000><P>&nbsp;</P></BODY></SAMI>";
        let sami_vtt = convert_sami_to_vtt(sami);
        assert!(sami_vtt.contains("00:00:01.500 --> 00:00:04.000\nLine 1\nLine 2"));

        let ttml = "<tt><body><div><p begin=\"00:00:02.000\" end=\"00:00:05.000\">TTML<br/>Text</p></div></body></tt>";
        let ttml_vtt = convert_ttml_to_vtt(ttml);
        assert!(ttml_vtt.contains("00:00:02.000 --> 00:00:05.000\nTTML\nText"));

        let lrc = "[00:01.50]First lyric\n[00:04.00]Second lyric\n";
        let lrc_vtt = convert_lrc_to_vtt(lrc);
        assert!(lrc_vtt.contains("00:00:01.500 --> 00:00:04.000\nFirst lyric"));

        let mut utf16_bytes = vec![0xFFu8, 0xFEu8];
        for unit in "Hello".encode_utf16() {
            utf16_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_subtitle_bytes(&utf16_bytes), "Hello");

        let top_vtt = apply_vtt_position(&sbv_vtt, "top");
        assert!(top_vtt.contains("00:00:02.000 --> 00:00:05.500 line:6%"));
        let bot_vtt = apply_vtt_position(&top_vtt, "bottom");
        assert!(bot_vtt.contains("00:00:02.000 --> 00:00:05.500 line:90%"));
        assert!(!bot_vtt.contains("line:6%"));
    }

    #[test]
    fn parses_formats_and_sanitizes_ass() {
        assert_eq!(SubtitleFormat::parse("ASS"), Some(SubtitleFormat::Ass));
        assert_eq!(SubtitleFormat::parse("ssa"), Some(SubtitleFormat::Ssa));
        assert_eq!(SubtitleFormat::parse("srt"), Some(SubtitleFormat::Srt));
        assert_eq!(SubtitleFormat::parse("subrip"), Some(SubtitleFormat::Srt));
        assert_eq!(SubtitleFormat::parse("vtt"), Some(SubtitleFormat::Vtt));
        assert_eq!(SubtitleFormat::parse("webvtt"), Some(SubtitleFormat::Vtt));
        assert_eq!(SubtitleFormat::parse("sup"), None);
        assert_eq!(SubtitleFormat::parse("xyz"), None);

        let dirty = "[Script Info]\r\nTitle: Demo\r\n\r\n[Fonts]\r\nfontname: evil.ttf\r\nAAAA\r\n\r\n[V4+ Styles]\r\nStyle: Default,Arial,20\r\n\r\n[Graphics]\r\nimg.bmp\r\nBBBB\r\n\r\n[Events]\r\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\r\nDialogue: 0,0:00:01.00,0:00:04.00,Default,,0,0,0,,{\\pos(10,20)}Hi\0!\r\n";
        let clean = sanitize_ass(dirty);
        assert!(clean.contains("[Script Info]\nTitle: Demo\n"));
        assert!(!clean.contains("[Fonts]"));
        assert!(!clean.contains("evil.ttf"));
        assert!(!clean.contains("[Graphics]"));
        assert!(!clean.contains("img.bmp"));
        assert!(!clean.contains('\0'));
        assert!(clean.contains("[V4+ Styles]\nStyle: Default,Arial,20\n"));
        assert!(clean.contains(r"{\pos(10,20)}Hi!"));
    }

    #[test]
    fn shifts_ass_and_srt_and_converts_vtt_to_srt() {
        let ass = "[Script Info]\nTitle: T\n\n[V4+ Styles]\nFormat: Name, Fontname\nStyle: Default,Arial\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.50,0:00:03.00,Default,,0,0,0,,Gone\nDialogue: 0,0:00:04.00,0:00:08.50,Default,,0,0,0,,{\\pos(5,5)}Span, with comma\nDialogue: 0,0:00:10.00,0:00:12.25,Default,,0,0,0,,Later\n";
        let shifted = shift_ass_timestamps(ass, 5.0);
        assert!(!shifted.contains("Gone"), "{shifted}");
        assert!(
            shifted.contains(r"Dialogue: 0,0:00:00.00,0:00:03.50,Default,,0,0,0,,{\pos(5,5)}Span, with comma"),
            "{shifted}"
        );
        assert!(
            shifted.contains("Dialogue: 0,0:00:05.00,0:00:07.25,Default,,0,0,0,,Later"),
            "{shifted}"
        );
        // Custom Format column order
        let custom = "[Events]\nFormat: Text, End, Start\nDialogue: Hello,0:00:09.00,0:00:06.00\n";
        let custom_shifted = shift_ass_timestamps(custom, 2.0);
        assert!(custom_shifted.contains("Dialogue: Hello,0:00:07.00,0:00:04.00"), "{custom_shifted}");
        // Non-finite offset is a no-op
        assert_eq!(shift_ass_timestamps(ass, f64::NAN), ass);

        let srt = "1\n00:00:01,000 --> 00:00:03,000\nGone\n\n2\n00:00:04,500 --> 00:00:07,250\nLine 1\nLine 2\n";
        let srt_shifted = shift_srt_timestamps(srt, 5.0);
        assert!(!srt_shifted.contains("Gone"), "{srt_shifted}");
        assert_eq!(srt_shifted, "1\n00:00:00,000 --> 00:00:02,250\nLine 1\nLine 2\n\n");

        let vtt = "WEBVTT\n\nNOTE ignore me\n\nSTYLE\n::cue { color: red; }\n\n00:00:01.250 --> 00:00:03.500 line:10%\nHello\n";
        assert_eq!(convert_vtt_to_srt(vtt), "1\n00:00:01,250 --> 00:00:03,500\nHello\n\n");

        assert_eq!(
            format_embedded_ass_packet(b"3,1,Default,,0,0,0,,{\\an8}Hi\0\r\n", 1.5, 4.25).as_deref(),
            Some("Dialogue: 1,0:00:01.50,0:00:04.25,Default,,0,0,0,,{\\an8}Hi\n")
        );
        assert_eq!(format_embedded_ass_packet(b"", 0.0, 1.0), None);
        assert_eq!(format_embedded_ass_packet(b"broken", 0.0, 1.0), None);
        // Invalid UTF-8 bytes decoded as U+FFFD must not panic on a byte-index slice boundary.
        assert_eq!(
            format_embedded_ass_packet(b"a\xff\xff\xff\xff,1,Default,,0,0,0,,Hi", 1.0, 2.0)
                .as_deref(),
            Some("Dialogue: 1,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hi\n")
        );
        // Non-finite offset is a no-op for VTT too.
        assert_eq!(shift_vtt_timestamps(vtt, f64::NAN), vtt);
    }
}
