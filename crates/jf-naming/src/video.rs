use std::collections::HashMap;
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
    pub provider_ids: HashMap<String, String>,
}

/// Parses Jellyfin-style provider ID tags in folder or file names:
/// e.g. `[tmdbid-27205]`, `{tmdb-27205}`, `[imdbid-tt1375666]`, `{imdb-tt1375666}`, `[tvdbid-12345]`.
pub fn parse_provider_ids(input: &str) -> HashMap<String, String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)[\[\{]\s*(tmdb|imdb|tvdb)(?:id)?\s*[-=:]\s*([a-z0-9]+)\s*[\]\}]").unwrap()
    });
    let mut ids = HashMap::new();
    for caps in re.captures_iter(input) {
        let key = match caps[1].to_ascii_lowercase().as_str() {
            "tmdb" => "Tmdb",
            "imdb" => "Imdb",
            "tvdb" => "Tvdb",
            _ => continue,
        };
        ids.insert(key.to_string(), caps[2].to_string());
    }
    ids
}

/// Removes `[tmdbid-...]` / `{imdb-...}` provider ID tags from a name before title parsing.
pub fn strip_provider_ids(input: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)[\[\{]\s*(?:tmdb|imdb|tvdb)(?:id)?\s*[-=:]\s*[a-z0-9]+\s*[\]\}]").unwrap()
    });
    re.replace_all(input, " ").trim().to_string()
}

/// Returns true if the path is a Jellyfin extra, trailer, featurette, or sample video
/// (matching upstream `Emby.Naming.Video.ExtraRuleResolver`).
pub fn is_extra_or_sample_path(root: &Path, path: &Path) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    if let Some(parent) = rel.parent() {
        for comp in parent.components() {
            if let Some(name) = comp.as_os_str().to_str() {
                let lower = name.trim().to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "trailers"
                        | "extras"
                        | "featurettes"
                        | "behind the scenes"
                        | "deleted scenes"
                        | "interviews"
                        | "scenes"
                        | "shorts"
                        | "samples"
                        | "sample"
                        | "theme-music"
                        | "backdrops"
                ) {
                    return true;
                }
            }
        }
    }

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(stem.as_str(), "sample" | "trailer") {
        return true;
    }
    const EXTRA_SUFFIXES: &[&str] = &[
        "-trailer",
        ".trailer",
        "-sample",
        ".sample",
        "-behindthescenes",
        "-deleted",
        "-deletedscene",
        "-featurette",
        "-interview",
        "-scene",
        "-short",
        "-extra",
    ];
    EXTRA_SUFFIXES.iter().any(|suf| stem.ends_with(suf))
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

/// Language tags that release names put after the title, in the capitalised forms release
/// groups write. `clean_title` drops only these exact forms, and only at the end of a title, so
/// real words such as "Hun" in "Attila the Hun" stay.
const RELEASE_LANGUAGE_TAGS: &[&str] = &[
    "PL", "HUN", "ENG", "GER", "ITA", "FRE", "FRA", "SPA", "ESP", "RUS", "JPN", "KOR", "CZE",
    "MULTI", "MULTi", "NORDIC", "NORDiC", "VOSTFR", "SUBBED", "DUBBED", "PLDUB", "PLSUB",
];

/// Turns the title part of a file name into a display title: separators become spaces, and
/// everything from the first quality or resolution tag on is dropped, as are language tags left
/// at the end. Returns an empty string when only release noise was there.
pub fn clean_title(raw: &str) -> String {
    static QUALITY_RE: OnceLock<Regex> = OnceLock::new();
    let quality_re = QUALITY_RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(\d{3,4}[pi]|\d{3,4}x\d{3,4}|4k|uhd|hdr|hdr10|dv|dovi|bluray|blu-ray|bdrip|brrip|webrip|web-dl|webdl|amzn|nf|hulu|hdtv|pdtv|dvdrip|remux|x264|x265|h264|h265|h\.264|h\.265|hevc|av1|aac|ac3|eac3|ddp5|dts|atmos|proper|repack|3d|hsbs|fsbs|sbs3d|sbs|htab|ftab|tab|mvc)\b.*",
        )
        .unwrap()
    });

    let is_edge = |c: char| c.is_whitespace() || matches!(c, '-' | '(' | '[' | ']' | ')');
    let replaced = raw.replace(['.', '_'], " ");
    let stripped = quality_re.replace(&replaced, "");
    let mut words: Vec<&str> = stripped.split_whitespace().collect();
    while let Some(last) = words.last().map(|w| w.trim_matches(is_edge)) {
        if !last.is_empty() && !RELEASE_LANGUAGE_TAGS.contains(&last) {
            break;
        }
        words.pop();
    }
    words.join(" ").trim_matches(is_edge).to_string()
}

/// Parse a movie filename (stem or full path) into title, optional year, 3D format, and provider IDs.
pub fn parse_movie_name(input: &str) -> ParsedMovie {
    let f3d = parse_format_3d(input);
    let provider_ids = parse_provider_ids(input);
    let raw_stem = Path::new(input)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(input);
    let stem = strip_provider_ids(raw_stem);

    static PAREN_YEAR_RE: OnceLock<Regex> = OnceLock::new();
    static DOT_YEAR_RE: OnceLock<Regex> = OnceLock::new();

    let paren_re = PAREN_YEAR_RE.get_or_init(|| {
        Regex::new(r"^(?P<title>.+?)\s*[\(\[](?P<year>(?:19|20)\d{2})[\)\]]").unwrap()
    });
    if let Some(caps) = paren_re.captures(&stem) {
        let title = clean_title(&caps["title"]);
        let year = caps["year"].parse::<i32>().ok();
        if !title.is_empty() {
            return ParsedMovie {
                title,
                year,
                format_3d: f3d.format_3d,
                provider_ids,
            };
        }
    }

    let dot_re = DOT_YEAR_RE.get_or_init(|| {
        Regex::new(r"^(?P<title>.+?)[\s\._-]+(?P<year>(?:19|20)\d{2})(?:[\s\._-]|$)").unwrap()
    });
    if let Some(caps) = dot_re.captures(&stem) {
        let title = clean_title(&caps["title"]);
        let year = caps["year"].parse::<i32>().ok();
        if !title.is_empty() {
            return ParsedMovie {
                title,
                year,
                format_3d: f3d.format_3d,
                provider_ids,
            };
        }
    }

    ParsedMovie {
        title: clean_title(&stem),
        year: None,
        format_3d: f3d.format_3d,
        provider_ids,
    }
}

/// Resolves a movie's title, year, and provider IDs using upstream Jellyfin's folder-first rule:
/// when a movie sits in its own dedicated subfolder under `root` (e.g. `Movies/Inception (2010)/movie.mkv`),
/// the parent folder name is used; when a folder contains multiple distinct movie files (e.g. `Movies/Action/`),
/// the individual filename is used.
pub fn resolve_movie_from_path(root: &Path, path: &Path) -> ParsedMovie {
    let file_parsed = parse_movie_name(&path.to_string_lossy());
    let Some(parent) = path.parent() else {
        return file_parsed;
    };
    if parent == root {
        return file_parsed;
    }
    let Some(folder_name) = parent.file_name().and_then(|n| n.to_str()) else {
        return file_parsed;
    };

    // Count non-extra video files directly inside `parent` to detect single-movie folders
    // (matching upstream Jellyfin's MovieResolver / VideoListResolver behavior).
    let sibling_videos = std::fs::read_dir(parent)
        .ok()
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| {
                    let p = e.path();
                    p.is_file() && is_video_file(&p) && !is_extra_or_sample_path(root, &p)
                })
                .count()
        })
        .unwrap_or(1);

    let folder_parsed = parse_movie_name(folder_name);
    let mut merged_ids = folder_parsed.provider_ids.clone();
    for (k, v) in &file_parsed.provider_ids {
        merged_ids.entry(k.clone()).or_insert_with(|| v.clone());
    }

    let is_generic_folder = matches!(
        folder_parsed.title.to_ascii_lowercase().as_str(),
        "" | "movies" | "films" | "video" | "videos" | "downloads" | "4k" | "1080p" | "uhd" | "hd"
    );

    if sibling_videos <= 1 && !is_generic_folder && !folder_parsed.title.is_empty() {
        ParsedMovie {
            title: folder_parsed.title,
            year: folder_parsed.year.or(file_parsed.year),
            format_3d: file_parsed.format_3d.or(folder_parsed.format_3d),
            provider_ids: merged_ids,
        }
    } else {
        ParsedMovie {
            title: file_parsed.title,
            year: file_parsed.year.or(folder_parsed.year),
            format_3d: file_parsed.format_3d,
            provider_ids: merged_ids,
        }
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
    fn clean_title_drops_release_language_tags_and_resolutions() {
        let cases = [
            ("PL.AMZN.WEB-DL.H264.DDP5.1-GROUP", ""),
            ("PL", ""),
            ("HUN.ENG.1080p.WEB", ""),
            ("MULTi.1080p", ""),
            ("NORDiC.1080p.WEB-DL", ""),
            ("576p.x264-GROUP", ""),
            ("1080i.HDTV", ""),
            ("[1920x1080]", ""),
            ("The.Pilot.PL.1080p.WEB-DL", "The Pilot"),
            ("The Pilot [ENG]", "The Pilot"),
            ("The.Pilot.PL.SUBBED", "The Pilot"),
            // Only the capitalised release forms, and only at the end: real words stay.
            ("Attila the Hun", "Attila the Hun"),
            ("The French Connection", "The French Connection"),
            ("The ENG Files", "The ENG Files"),
            ("Room 237", "Room 237"),
        ];
        for (raw, expected) in cases {
            assert_eq!(clean_title(raw), expected, "raw={raw}");
        }
        assert_eq!(parse_movie_name("Movie.Name.PL.1080p.WEB-DL.mkv").title, "Movie Name");
    }

    #[test]
    fn parses_movie_titles_and_years() {
        assert_eq!(
            parse_movie_name("The Matrix (1999).mkv"),
            ParsedMovie {
                title: "The Matrix".into(),
                year: Some(1999),
                format_3d: None,
                provider_ids: HashMap::new(),
            }
        );
        assert_eq!(
            parse_movie_name("Inception.2010.1080p.BluRay.x264.mkv"),
            ParsedMovie {
                title: "Inception".into(),
                year: Some(2010),
                format_3d: None,
                provider_ids: HashMap::new(),
            }
        );
        assert_eq!(
            parse_movie_name("Oblivion.3d.hsbs.mkv"),
            ParsedMovie {
                title: "Oblivion".into(),
                year: None,
                format_3d: Some("hsbs".into()),
                provider_ids: HashMap::new(),
            }
        );

        let with_ids = parse_movie_name("Inception (2010) [tmdbid-27205] {imdb-tt1375666}.mkv");
        assert_eq!(with_ids.title, "Inception");
        assert_eq!(with_ids.year, Some(2010));
        assert_eq!(with_ids.provider_ids.get("Tmdb").map(String::as_str), Some("27205"));
        assert_eq!(with_ids.provider_ids.get("Imdb").map(String::as_str), Some("tt1375666"));
    }

    #[test]
    fn resolves_movie_folder_and_skips_extras() {
        let root = std::env::temp_dir().join(format!("jf-movie-naming-{}", std::process::id()));
        let single_dir = root.join("Inception (2010) [tmdbid-27205]");
        let multi_dir = root.join("Action");
        let trailer_dir = single_dir.join("trailers");
        std::fs::create_dir_all(&trailer_dir).unwrap();
        std::fs::create_dir_all(&multi_dir).unwrap();

        let single_file = single_dir.join("movie.mkv");
        let trailer_file = trailer_dir.join("clip.mkv");
        let multi_a = multi_dir.join("The Matrix (1999).mkv");
        let multi_b = multi_dir.join("Gladiator (2000).mkv");
        for f in [&single_file, &trailer_file, &multi_a, &multi_b] {
            std::fs::write(f, b"x").unwrap();
        }

        let resolved_single = resolve_movie_from_path(&root, &single_file);
        assert_eq!(resolved_single.title, "Inception");
        assert_eq!(resolved_single.year, Some(2010));
        assert_eq!(resolved_single.provider_ids.get("Tmdb").map(String::as_str), Some("27205"));

        let resolved_multi = resolve_movie_from_path(&root, &multi_a);
        assert_eq!(resolved_multi.title, "The Matrix");
        assert_eq!(resolved_multi.year, Some(1999));

        assert!(is_extra_or_sample_path(&root, &trailer_file));
        assert!(is_extra_or_sample_path(&root, &single_dir.join("Inception-trailer.mp4")));
        assert!(is_extra_or_sample_path(&root, &single_dir.join("sample.mkv")));
        assert!(!is_extra_or_sample_path(&root, &single_file));

        let _ = std::fs::remove_dir_all(&root);
    }
}
