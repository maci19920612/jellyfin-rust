use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "m4v", "avi", "mov", "wmv", "webm", "ts", "m2ts", "flv", "mpg", "mpeg", "ogv",
    "divx", "asf", "vob",
];

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "aac", "ogg", "opus", "wav", "wma", "alac", "aiff", "mka", "aa",
];

pub fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMovie {
    pub title: String,
    pub year: Option<i32>,
    pub format_3d: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format3DResult {
    pub is_3d: bool,
    pub format_3d: Option<String>,
}

/// Port of `Emby.Naming.Video.Format3DParser.Parse`.
pub fn parse_format_3d(input: &str) -> Format3DResult {
    static RE_3D: OnceLock<Regex> = OnceLock::new();
    let re = RE_3D.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[\s\._\-\[\(])(?:3d[\s\._\-]*)?(hsbs|fsbs|sbs3d|sbs|htab|ftab|tab|mvc)(?:[\s\._\-\]\)]|$)")
            .unwrap()
    });

    // Strip file extension if present
    let without_ext = match input.rsplit_once('.') {
        Some((stem, ext)) if VIDEO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()) => stem,
        _ => input,
    };

    if let Some(caps) = re.captures(without_ext) {
        let fmt = caps[1].to_ascii_lowercase();
        Format3DResult {
            is_3d: true,
            format_3d: Some(fmt),
        }
    } else {
        Format3DResult {
            is_3d: false,
            format_3d: None,
        }
    }
}

pub fn clean_title(raw: &str) -> String {
    static QUALITY_RE: OnceLock<Regex> = OnceLock::new();
    let quality_re = QUALITY_RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(2160p|1080p|720p|480p|4k|uhd|hdr|hdr10|dv|dovi|bluray|blu-ray|bdrip|brrip|webrip|web-dl|webdl|amzn|nf|hulu|hdtv|pdtv|dvdrip|remux|x264|x265|h264|h265|h\.264|h\.265|hevc|av1|aac|ac3|eac3|ddp5|dts|atmos|proper|repack|3d|hsbs|fsbs|sbs3d|sbs|htab|ftab|tab|mvc)\b.*",
        )
        .unwrap()
    });

    let replaced = raw.replace(['.', '_'], " ");
    let stripped = quality_re.replace(&replaced, "");
    stripped
        .trim_matches(|c: char| {
            c.is_whitespace() || c == '-' || c == '(' || c == '[' || c == ']' || c == ')'
        })
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse a movie filename (stem or full path) into title, optional year, and optional 3D format.
pub fn parse_movie_name(input: &str) -> ParsedMovie {
    let f3d = parse_format_3d(input);
    let stem = Path::new(input)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(input);

    static PAREN_YEAR_RE: OnceLock<Regex> = OnceLock::new();
    static DOT_YEAR_RE: OnceLock<Regex> = OnceLock::new();

    let paren_re = PAREN_YEAR_RE.get_or_init(|| {
        Regex::new(r"^(?P<title>.+?)\s*[\(\[](?P<year>(?:19|20)\d{2})[\)\]]").unwrap()
    });
    if let Some(caps) = paren_re.captures(stem) {
        let title = clean_title(&caps["title"]);
        let year = caps["year"].parse::<i32>().ok();
        if !title.is_empty() {
            return ParsedMovie {
                title,
                year,
                format_3d: f3d.format_3d,
            };
        }
    }

    let dot_re = DOT_YEAR_RE.get_or_init(|| {
        Regex::new(r"^(?P<title>.+?)[\s\._-]+(?P<year>(?:19|20)\d{2})(?:[\s\._-]|$)").unwrap()
    });
    if let Some(caps) = dot_re.captures(stem) {
        let title = clean_title(&caps["title"]);
        let year = caps["year"].parse::<i32>().ok();
        if !title.is_empty() {
            return ParsedMovie {
                title,
                year,
                format_3d: f3d.format_3d,
            };
        }
    }

    ParsedMovie {
        title: clean_title(stem),
        year: None,
        format_3d: f3d.format_3d,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from Jellyfin.Naming.Tests/Video/Format3DTests.cs
    #[test]
    fn kodi_and_expanded_format_3d() {
        let cases = [
            ("Super movie.3d.mp4", false, None),
            ("Super movie.3d.hsbs.mp4", true, Some("hsbs")),
            ("Super movie.3d.sbs.mp4", true, Some("sbs")),
            ("Super movie.3d.htab.mp4", true, Some("htab")),
            ("Super movie.3d.tab.mp4", true, Some("tab")),
            ("Super movie 3d hsbs.mp4", true, Some("hsbs")),
            ("Super movie (2009) 3d hsbs", true, Some("hsbs")),
            ("Super movie (2009).3d.sbs", true, Some("sbs")),
            ("Super movie (2009) 3d htab", true, Some("htab")),
            ("Super movie (2009).hsbs", true, Some("hsbs")),
            ("Super movie (2009) 3d", false, None),
            ("Super movie.hsbs.mp4", true, Some("hsbs")),
            ("Super movie.sbs3d.mp4", true, Some("sbs3d")),
            ("Super movie.3d.mvc.mp4", true, Some("mvc")),
            ("Super movie [3d].mp4", false, None),
            ("Super movie [hsbs].mp4", true, Some("hsbs")),
            ("Super movie [fsbs].mp4", true, Some("fsbs")),
            ("Super movie [ftab].mp4", true, Some("ftab")),
            ("Super movie [htab].mp4", true, Some("htab")),
            ("Super movie [sbs3d].mp4", true, Some("sbs3d")),
        ];
        for (input, exp_3d, exp_fmt) in cases {
            let r = parse_format_3d(input);
            assert_eq!(r.is_3d, exp_3d, "input={input}");
            assert_eq!(r.format_3d.as_deref(), exp_fmt, "input={input}");
        }
    }

    #[test]
    fn parses_movie_titles_and_years() {
        assert_eq!(
            parse_movie_name("The Matrix (1999).mkv"),
            ParsedMovie {
                title: "The Matrix".into(),
                year: Some(1999),
                format_3d: None,
            }
        );
        assert_eq!(
            parse_movie_name("Inception.2010.1080p.BluRay.x264.mkv"),
            ParsedMovie {
                title: "Inception".into(),
                year: Some(2010),
                format_3d: None,
            }
        );
        assert_eq!(
            parse_movie_name("Oblivion.3d.hsbs.mkv"),
            ParsedMovie {
                title: "Oblivion".into(),
                year: None,
                format_3d: Some("hsbs".into()),
            }
        );
    }
}
