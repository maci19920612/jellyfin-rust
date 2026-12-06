use std::path::Path;

use crate::video::AUDIO_EXTENSIONS;

const SUBTITLE_EXTENSIONS: &[&str] = &[
    "ass", "dfxp", "lrc", "mks", "sami", "sbv", "smi", "srt", "ssa", "sub", "ttml", "vtt",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalMediaKind {
    Audio,
    Subtitle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalFileInfo {
    pub path: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
    pub is_forced: bool,
    pub codec: String,
}

fn map_iso_language(token: &str) -> Option<&'static str> {
    match token.to_ascii_lowercase().as_str() {
        "en" | "eng" | "english" => Some("eng"),
        "fr" | "fre" | "fra" | "french" => Some("fre"),
        "hi" | "hin" | "hindi" => Some("hin"),
        "es" | "spa" | "spanish" => Some("spa"),
        "de" | "ger" | "deu" | "german" => Some("ger"),
        "hu" | "hun" | "hungarian" => Some("hun"),
        "it" | "ita" | "italian" => Some("ita"),
        "ja" | "jpn" | "japanese" => Some("jpn"),
        "ko" | "kor" | "korean" => Some("kor"),
        "zh" | "chi" | "zho" | "chinese" => Some("chi"),
        "ru" | "rus" | "russian" => Some("rus"),
        "pt" | "por" | "portuguese" => Some("por"),
        "pl" | "pol" | "polish" => Some("pol"),
        "nl" | "dut" | "nld" | "dutch" => Some("dut"),
        "sv" | "swe" | "swedish" => Some("swe"),
        "ar" | "ara" | "arabic" => Some("ara"),
        _ => None,
    }
}

/// Port of `Emby.Naming.ExternalFiles.ExternalPathParser.ParseFile`.
pub fn parse_external_file(
    path: &str,
    base_stem: &str,
    kind: ExternalMediaKind,
) -> Option<ExternalFileInfo> {
    if path.is_empty() {
        return None;
    }
    let p = Path::new(path);
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    let valid = match kind {
        ExternalMediaKind::Audio => AUDIO_EXTENSIONS.contains(&ext.as_str()),
        ExternalMediaKind::Subtitle => SUBTITLE_EXTENSIONS.contains(&ext.as_str()),
    };
    if !valid {
        return None;
    }

    let file_stem = p.file_stem()?.to_str()?;
    let suffix = if !base_stem.is_empty() && file_stem.starts_with(base_stem) {
        &file_stem[base_stem.len()..]
    } else {
        ""
    };

    let mut is_default = false;
    let mut is_forced = false;
    let mut language: Option<String> = None;
    let mut title_parts: Vec<&str> = Vec::new();

    // Parse from right to left (matching Jellyfin ExternalPathParser semantics)
    let raw_parts: Vec<&str> = suffix.split('.').filter(|s| !s.is_empty()).collect();
    for part in raw_parts.into_iter().rev() {
        let lower = part.to_ascii_lowercase();
        if lower == "default" {
            is_default = true;
        } else if lower == "forced" || lower == "foreign" {
            is_forced = true;
        } else if language.is_none()
            && let Some(iso) = map_iso_language(part)
        {
            language = Some(iso.to_string());
        } else {
            title_parts.push(part);
        }
    }
    title_parts.reverse();
    let title = (!title_parts.is_empty()).then(|| title_parts.join("."));

    Some(ExternalFileInfo {
        path: path.to_string(),
        language,
        title,
        is_default,
        is_forced,
        codec: ext,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from Jellyfin.Naming.Tests/ExternalFiles/ExternalPathParserTests.cs
    #[test]
    fn audio_and_subtitle_extension_matching() {
        for bad in ["", "MyVideo.ass", "MyVideo.mks", "MyVideo.sami", "MyVideo.srt", "MyVideo.m4v"] {
            assert!(parse_external_file(bad, "", ExternalMediaKind::Audio).is_none());
        }
        for ok in ["MyVideo.aa", "MyVideo.aac", "MyVideo.flac", "MyVideo.m4a", "MyVideo.mka", "MyVideo.mp3"] {
            assert!(parse_external_file(ok, "", ExternalMediaKind::Audio).is_some());
        }
        for bad in ["", "MyVideo.aa", "MyVideo.aac", "MyVideo.flac", "MyVideo.mka", "MyVideo.m4v"] {
            assert!(parse_external_file(bad, "", ExternalMediaKind::Subtitle).is_none());
        }
        for ok in ["MyVideo.ass", "MyVideo.mks", "MyVideo.sami", "MyVideo.srt", "MyVideo.vtt"] {
            assert!(parse_external_file(ok, "", ExternalMediaKind::Subtitle).is_some());
        }
    }

    #[test]
    fn parses_flags_language_and_title() {
        let r = parse_external_file("MyVideo.DEFAULT.FORCED.srt", "MyVideo", ExternalMediaKind::Subtitle).unwrap();
        assert!(r.is_default && r.is_forced);

        let r = parse_external_file("MyVideo.foreign.srt", "MyVideo", ExternalMediaKind::Subtitle).unwrap();
        assert!(!r.is_default && r.is_forced);

        let r = parse_external_file("MyVideo.en.srt", "MyVideo", ExternalMediaKind::Subtitle).unwrap();
        assert_eq!(r.language.as_deref(), Some("eng"));
        assert_eq!(r.title, None);

        let r = parse_external_file("MyVideo.title.en.fr.srt", "MyVideo", ExternalMediaKind::Subtitle).unwrap();
        assert_eq!(r.language.as_deref(), Some("fre"));
        assert_eq!(r.title.as_deref(), Some("title.en"));
    }
}
