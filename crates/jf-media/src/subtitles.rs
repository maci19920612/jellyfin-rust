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

pub async fn load_external_subtitle_vtt(path: &Path) -> Result<String, SubtitleError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "mks" {
        return extract_embedded_subtitle_vtt(path, 0).await;
    }
    let bytes = tokio::fs::read(path).await?;
    let raw = decode_subtitle_bytes(&bytes);
    match ext.as_str() {
        "vtt" => Ok(sanitize_vtt(&raw)),
        "srt" => Ok(convert_srt_to_vtt(&raw)),
        "ass" | "ssa" => Ok(convert_ass_to_vtt(&raw)),
        "sbv" => Ok(convert_sbv_to_vtt(&raw)),
        "sub" => Ok(convert_sub_to_vtt(&raw)),
        "smi" | "sami" => Ok(convert_sami_to_vtt(&raw)),
        "ttml" | "dfxp" => Ok(convert_ttml_to_vtt(&raw)),
        "lrc" => Ok(convert_lrc_to_vtt(&raw)),
        _ => extract_embedded_subtitle_vtt(path, 0).await,
    }
}

pub async fn extract_embedded_subtitle_vtt(
    media_path: &Path,
    stream_index: i32,
) -> Result<String, SubtitleError> {
    let path_buf = media_path.to_path_buf();
    if let Some(exe) = crate::worker::worker_executable() {
        let request = crate::worker::WorkerRequest::ExtractSubtitle {
            path: path_buf,
            stream_index,
        };
        return crate::worker::run_for_result(&exe, request)
            .await
            .map_err(SubtitleError::ExtractionFailed);
    }
    tokio::task::spawn_blocking(move || extract_subtitle_sync(&path_buf, stream_index))
        .await
        .map_err(|e| SubtitleError::ExtractionFailed(e.to_string()))?
}

pub(crate) fn extract_subtitle_sync(media_path: &Path, stream_index: i32) -> Result<String, SubtitleError> {
    ensure_ffmpeg_init();
    let mut ictx = crate::input::open_input(media_path)
        .map_err(|e| SubtitleError::ExtractionFailed(e.to_string()))?;

    let (time_base, codec_id) = {
        let stream = ictx
            .stream(stream_index as usize)
            .ok_or(SubtitleError::NotFound)?;
        let tb = stream.time_base();
        (
            tb.numerator() as f64 / tb.denominator().max(1) as f64,
            stream.parameters().id(),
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

    let mut out = String::from("WEBVTT\n\n");
    for (stream, packet) in ictx.packets() {
        if stream.index() as i32 != stream_index {
            continue;
        }
        let Some(data) = packet.data() else {
            continue;
        };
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
        let text = clean_subtitle_text(&raw_text);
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
}
