use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

use crate::video::{clean_title, parse_provider_ids, strip_provider_ids};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSeries {
    pub name: String,
    pub year: Option<i32>,
    pub provider_ids: HashMap<String, String>,
}

/// Replaces runs of `.` or `_` that border a word of >= 2 characters with a single space,
/// preserving acronyms like `S.H.I.E.L.D.` (faithful port of upstream Jellyfin's
/// `Emby.Naming.TV.SeriesResolver.SeriesNameRegex`).
fn replace_word_separators(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let is_sep = |c: char| c == '.' || c == '_';
    let is_word = |c: char| !c.is_whitespace() && !is_sep(c);
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if is_sep(chars[i]) {
            let run_start = i;
            while i < chars.len() && is_sep(chars[i]) {
                i += 1;
            }
            let left_two = run_start >= 2
                && is_word(chars[run_start - 1])
                && is_word(chars[run_start - 2]);
            let right_two = i + 1 < chars.len() && is_word(chars[i]) && is_word(chars[i + 1]);
            if left_two || right_two {
                out.push(' ');
            } else {
                for &c in &chars[run_start..i] {
                    out.push(c);
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Faithful port of `Emby.Naming.TV.SeriesResolver.Resolve`:
/// extracts `[tmdbid-...]`/`[imdbid-...]` provider IDs, handles `Title (YYYY)` (including numeric
/// titles like `1923 (2022)`), normalizes `.`/`_` separators while preserving acronyms like
/// `S.H.I.E.L.D.`, and strips trailing season/release tags from torrent-style folders.
pub fn resolve_series_name(dir_name: &str) -> ParsedSeries {
    let provider_ids = parse_provider_ids(dir_name);
    let stripped = strip_provider_ids(dir_name);

    static TITLE_YEAR_RE: OnceLock<Regex> = OnceLock::new();
    let title_year_re = TITLE_YEAR_RE.get_or_init(|| {
        Regex::new(r"^(?P<title>.+?)\s*[\(\[](?P<year>(?:19|20)\d{2})[\)\]]").unwrap()
    });
    if let Some(caps) = title_year_re.captures(&stripped) {
        let raw_title = caps["title"].trim();
        let year = caps["year"].parse::<i32>().ok();
        let name = replace_word_separators(raw_title);
        if !name.is_empty() {
            return ParsedSeries {
                name,
                year,
                provider_ids,
            };
        }
    }

    // Strip trailing torrent-style season/quality tags (e.g. `Cyberpunk.Edgerunners.S01.1080p.WEB-DL`)
    static RELEASE_TAIL_RE: OnceLock<Regex> = OnceLock::new();
    let release_tail = RELEASE_TAIL_RE.get_or_init(|| {
        Regex::new(r"(?i)[\s\._-]+(?:S\d{1,4}(?:E\d{1,4})?|Season[\s\._-]+\d{1,4}|2160p|1080p|720p|480p|4k|uhd|web-dl|webdl|webrip|bluray|bdrip|hdtv|x264|x265|hevc|complete)\b.*").unwrap()
    });
    let without_release = release_tail.replace(&stripped, "");
    let name = replace_word_separators(without_release.trim());
    let final_name = if name.is_empty() {
        stripped
    } else {
        name
    };

    ParsedSeries {
        name: final_name,
        year: None,
        provider_ids,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EpisodeParseResult {
    pub series_name: Option<String>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub ending_episode_number: Option<i32>,
    pub title: Option<String>,
    pub air_date: Option<(i32, u32, u32)>,
}

/// Port of `Emby.Naming.TV.SeasonPathParser`.
pub fn parse_season_dir(dir_name: &str) -> Option<i32> {
    let trimmed = dir_name.trim();
    if trimmed.eq_ignore_ascii_case("specials") {
        return Some(0);
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)^(?:season|s)[\s\._-]*(\d{1,4})$").unwrap());
    re.captures(trimmed).and_then(|c| c[1].parse::<i32>().ok())
}

/// The title captured by the SxxExx or 1x02 expression, from whichever branch matched.
fn episode_title<'a>(caps: &regex::Captures<'a>) -> &'a str {
    caps.name("title")
        .or_else(|| caps.name("title_after_ep"))
        .map_or("", |m| m.as_str())
}

/// Port of `Emby.Naming.TV.EpisodePathParser.Parse`.
pub fn parse_episode_path(path: &str) -> Option<EpisodeParseResult> {
    let p = Path::new(path);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    let parent_season = p
        .parent()
        .and_then(|d| d.file_name())
        .and_then(|n| n.to_str())
        .and_then(parse_season_dir);

    // 1. SxxExx / Sxx x Exx / SxxxxExxx (with optional multi-episode Eyy / -Eyy / -yy).
    // As upstream, an ending episode needs a marker (`E`, or a dash) and must end at a separator,
    // so `S03E02.480p` and `S09E14-1080p` are not ranges. Without one, the title may follow the
    // episode number directly (`S01E02Pilot`).
    static SXXEXX_RE: OnceLock<Regex> = OnceLock::new();
    let sxxexx = SXXEXX_RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?P<series>.*?)[\s\._-]*S(?P<season>\d{1,4})[\s\._x-]*E(?P<ep>\d{1,4})(?:(?:(?:(?:-|\s+-\s+)?x?E|-x?)(?P<end_ep>\d{1,4}))+(?:[\s\._\-\[\]\(\)]+(?P<title>.*))?|[\s\._-]*(?P<title_after_ep>.*))$",
        )
        .unwrap()
    });
    if let Some(caps) = sxxexx.captures(stem) {
        let series = clean_title(caps.name("series").map(|m| m.as_str()).unwrap_or(""));
        let season = caps["season"].parse::<i32>().ok();
        let ep = caps["ep"].parse::<i32>().ok();
        let end_ep = caps
            .name("end_ep")
            .and_then(|m| m.as_str().parse::<i32>().ok());
        let title = clean_title(episode_title(&caps));
        return Some(EpisodeParseResult {
            series_name: (!series.is_empty()).then_some(series),
            season_number: season.or(parent_season),
            episode_number: ep,
            ending_episode_number: end_ep,
            title: (!title.is_empty()).then_some(title),
            air_date: None,
        });
    }

    // 2. "Season X Episode Y"
    static SEASON_EP_RE: OnceLock<Regex> = OnceLock::new();
    let season_ep = SEASON_EP_RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?P<series>.*?)[\s\._-]*Season[\s\._-]+(?P<season>\d{1,4})[\s\._-]+Episode[\s\._-]+(?P<ep>\d{1,4})(?:[\s\._-]*(?P<title>.*))?$",
        )
        .unwrap()
    });
    if let Some(caps) = season_ep.captures(stem) {
        let series = clean_title(caps.name("series").map(|m| m.as_str()).unwrap_or(""));
        let season = caps["season"].parse::<i32>().ok();
        let ep = caps["ep"].parse::<i32>().ok();
        let title = clean_title(caps.name("title").map(|m| m.as_str()).unwrap_or(""));
        return Some(EpisodeParseResult {
            series_name: (!series.is_empty()).then_some(series),
            season_number: season.or(parent_season),
            episode_number: ep,
            ending_episode_number: None,
            title: (!title.is_empty()).then_some(title),
            air_date: None,
        });
    }

    // 3. 1x03 / 02x03-04-15 / 02x03 - 02x04 / S01x02 / 2009x02. Ending episodes follow the
    // same rules as above.
    static X_RE: OnceLock<Regex> = OnceLock::new();
    let x_re = X_RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?P<series>.*?)[\s\._-]*S?(?P<season>\d{1,4})x(?P<ep>\d{1,4})(?:(?:(?:(?:-|\s+-\s+)?(?:\d+x|x|E)|-)(?P<end_ep>\d{1,4}))+(?:[\s\._\-\[\]\(\)]+(?P<title>.*))?|[\s\._-]*(?P<title_after_ep>.*))$",
        )
        .unwrap()
    });
    if let Some(caps) = x_re.captures(stem) {
        let season = caps["season"].parse::<i32>().ok();
        let ep = caps["ep"].parse::<i32>().ok();
        let is_resolution = matches!((season, ep), (Some(s), Some(e)) if s >= 320 && e >= 240);
        if !is_resolution {
            let series = clean_title(caps.name("series").map(|m| m.as_str()).unwrap_or(""));
            let end_ep = caps
                .name("end_ep")
                .and_then(|m| m.as_str().parse::<i32>().ok());
            let title = clean_title(episode_title(&caps));
            return Some(EpisodeParseResult {
                series_name: (!series.is_empty()).then_some(series),
                season_number: season.or(parent_season),
                episode_number: ep,
                ending_episode_number: end_ep,
                title: (!title.is_empty()).then_some(title),
                air_date: None,
            });
        }
    }

    // 4. Daily episode: YYYY-MM-DD or YYYY.MM.DD
    static DAILY_RE: OnceLock<Regex> = OnceLock::new();
    let daily_re = DAILY_RE.get_or_init(|| {
        Regex::new(
            r"^(?P<series>.*?)[\s\._-]+(?P<y>(?:19|20)\d{2})[\.-](?P<m>\d{2})[\.-](?P<d>\d{2})(?:[\s\._-]*(?P<title>.*))?$",
        )
        .unwrap()
    });
    if let Some(caps) = daily_re.captures(stem) {
        let series = clean_title(caps.name("series").map(|m| m.as_str()).unwrap_or(""));
        let y = caps["y"].parse::<i32>().ok()?;
        let m = caps["m"].parse::<u32>().ok()?;
        let d = caps["d"].parse::<u32>().ok()?;
        let title = clean_title(caps.name("title").map(|m| m.as_str()).unwrap_or(""));
        return Some(EpisodeParseResult {
            series_name: (!series.is_empty()).then_some(series),
            season_number: parent_season.or(Some(y)),
            episode_number: None,
            ending_episode_number: None,
            title: (!title.is_empty()).then_some(title),
            air_date: Some((y, m, d)),
        });
    }

    // 5. Explicit "Episode 16" / ".E07."
    static EP_WORD_RE: OnceLock<Regex> = OnceLock::new();
    let ep_word = EP_WORD_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[\s\._-])(?:Episode[\s\._-]+|E)(?P<ep>\d{1,4})(?:[\s\._-]|$)").unwrap()
    });
    if let Some(caps) = ep_word.captures(stem) {
        let ep = caps["ep"].parse::<i32>().ok();
        return Some(EpisodeParseResult {
            series_name: None,
            season_number: parent_season,
            episode_number: ep,
            ending_episode_number: None,
            title: None,
            air_date: None,
        });
    }

    // 6. Anime bracketed episode number e.g. `[VCB-Studio] Title [21][1080p]`
    static ANIME_BRACKET_RE: OnceLock<Regex> = OnceLock::new();
    let anime_bracket = ANIME_BRACKET_RE.get_or_init(|| {
        Regex::new(r"\[(?P<ep>\d{2,4})\]").unwrap()
    });
    if let Some(caps) = anime_bracket.captures(stem) {
        let ep = caps["ep"].parse::<i32>().ok();
        return Some(EpisodeParseResult {
            series_name: None,
            season_number: parent_season,
            episode_number: ep,
            ending_episode_number: None,
            title: None,
            air_date: None,
        });
    }

    // 7. Anime / absolute "Show Name - 136 [720p]" or "Case Closed - 317"
    static DASH_NUM_RE: OnceLock<Regex> = OnceLock::new();
    let dash_num = DASH_NUM_RE.get_or_init(|| {
        Regex::new(r"^(?P<series>.+?)\s+-\s+(?P<ep>\d{1,4})(?:\s*[\[\(]|$)").unwrap()
    });
    if let Some(caps) = dash_num.captures(stem) {
        let ep = caps["ep"].parse::<i32>().ok();
        let series = clean_title(&caps["series"]);
        return Some(EpisodeParseResult {
            series_name: (!series.is_empty()).then_some(series),
            season_number: parent_season,
            episode_number: ep,
            ending_episode_number: None,
            title: None,
            air_date: None,
        });
    }

    // 8. Leading number in a Season folder: `Season 2/02 - blah`, `Season 2/02.avi`, `Season 2/16 Some Title`, `Season 2/2. Infestation`
    if parent_season.is_some() {
        static LEAD_NUM_RE: OnceLock<Regex> = OnceLock::new();
        let lead_num = LEAD_NUM_RE.get_or_init(|| {
            Regex::new(r"^(?P<ep>\d{1,4})(?:[\s\._-]+(?P<title>.*))?$").unwrap()
        });
        if let Some(caps) = lead_num.captures(stem.trim()) {
            let ep = caps["ep"].parse::<i32>().ok();
            let title = clean_title(caps.name("title").map(|m| m.as_str()).unwrap_or(""));
            return Some(EpisodeParseResult {
                series_name: None,
                season_number: parent_season,
                episode_number: ep,
                ending_episode_number: None,
                title: (!title.is_empty()).then_some(title),
                air_date: None,
            });
        }

        // Trailing number: `Season 21/One Piece 1001`, `Season 1/seriesname 05`
        static TRAIL_NUM_RE: OnceLock<Regex> = OnceLock::new();
        let trail_num = TRAIL_NUM_RE.get_or_init(|| {
            Regex::new(r"^(?P<series>.+?)\s+(?P<ep>\d{1,4})$").unwrap()
        });
        if let Some(caps) = trail_num.captures(stem.trim()) {
            let ep = caps["ep"].parse::<i32>().ok();
            let series = clean_title(&caps["series"]);
            return Some(EpisodeParseResult {
                series_name: (!series.is_empty()).then_some(series),
                season_number: parent_season,
                episode_number: ep,
                ending_episode_number: None,
                title: None,
                air_date: None,
            });
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported directly from Jellyfin.Naming.Tests/TV/EpisodeNumberTests.cs
    #[test]
    fn ported_episode_number_tests() {
        let cases: &[(&str, i32)] = &[
            ("Season 21/One Piece 1001", 1001),
            ("Watchmen (2019)/Watchmen 1x03 [WEBDL-720p][EAC3 5.1][h264][-TBS] - She Was Killed by Space Junk.mkv", 3),
            ("The Daily Show/The Daily Show 25x22 - [WEBDL-720p][AAC 2.0][x264] Noah Baumbach-TBS.mkv", 22),
            ("Castle Rock 2x01 Que el rio siga su curso [WEB-DL HULU 1080p h264 Dual DD5.1 Subs].mkv", 1),
            ("After Life 1x06 Episodio 6 [WEB-DL NF 1080p h264 Dual DD 5.1 Sub].mkv", 6),
            ("Season 02/S02E03 blah.avi", 3),
            ("Season 2/02x03 - 02x04 - 02x15 - Ep Name.mp4", 3),
            ("Season 1/01x02 blah.avi", 2),
            ("Season 1/S01x02 blah.avi", 2),
            ("Season 1/S01E02 blah.avi", 2),
            ("Season 1/S01xE02 blah.avi", 2),
            ("Season 1/seriesname S01E02 blah.avi", 2),
            ("Season 2/Episode - 16.avi", 16),
            ("Season 2/Episode 16.avi", 16),
            ("Season 2/Episode 16 - Some Title.avi", 16),
            ("Season 2/16 Some Title.avi", 16),
            ("Season 2/7 - 12 Angry Men.avi", 7),
            ("Season 25/The Simpsons.S25E09.Steal this episode.mp4", 9),
            ("Season 1/Elementary - S01E23-E24-E26 - The Woman.mp4", 23),
            ("Season 2009/S2009E02 blah.avi", 2),
            ("Season 1/02 - blah.avi", 2),
            ("Season 2/02.avi", 2),
            ("Season 2/2. Infestation.avi", 2),
            ("Running Man/Running Man S2017E368.mkv", 368),
            ("Season 2/[HorribleSubs] Hunter X Hunter - 136 [720p].mkv", 136),
            ("Log Horizon 2/[HorribleSubs] Log Horizon 2 - 03 [720p].mkv", 3),
            ("Season 1/seriesname 05.mkv", 5),
            ("[BBT-RMX] Ranma ½ - 154 [50AC421A].mkv", 154),
            ("Season 2/Episode 21 - 94 Meetings.mp4", 21),
            ("/The.Legend.of.Condor.Heroes.2017.V2.web-dl/The.Legend.of.Condor.Heroes.2017.E07.V2.mkv", 7),
            ("Season 3/The Series Season 3 Episode 9 - The title.avi", 9),
            ("Season 3/The Series S3 E9 - The title.avi", 9),
            ("Season 3/S003 E009.avi", 9),
            ("Season 3/Season 3 Episode 9.avi", 9),
            ("[VCB-Studio] Re Zero kara Hajimeru Isekai Seikatsu [21][Ma10p_1080p][x265_flac].mkv", 21),
            ("[CASO&Sumisora][Oda_Nobuna_no_Yabou][04][BDRIP][1920x1080].mp4", 4),
            ("Case Closed (1996-2007)/Case Closed - 317.mkv", 317),
            ("Season 2/Hunter X Hunter - 101.mkv", 101),
            ("Season 1/Show Name - 1234 [720p].mkv", 1234),
            ("Sample Show/Season 05/Sample Show S05E05 Episode Title 720p WEB-DL H264.mkv", 5),
        ];

        for (path, expected_ep) in cases {
            let parsed = parse_episode_path(path).unwrap_or_else(|| panic!("failed to parse: {path}"));
            assert_eq!(parsed.episode_number, Some(*expected_ep), "path={path}");
        }
    }

    // Ending episode numbers from Jellyfin.Naming.Tests/TV/MultiEpisodeTests.cs, plus release
    // names whose resolution must not be read as one.
    #[test]
    fn ending_episode_needs_an_explicit_marker() {
        let cases: &[(&str, Option<i32>)] = &[
            ("Season 1/Elementary - S01E23-E24-E26 - The Woman.mp4", Some(26)),
            ("Season 1/S01E23E24 - The Woman.mp4", Some(24)),
            ("Season 1/S01E23-24 - The Woman.mp4", Some(24)),
            ("Season 1/S01E23 - E24 - The Woman.mp4", Some(24)),
            ("Season 1/S01E23-xE24.mp4", Some(24)),
            ("Season 2/02x03 - 02x04 - 02x15 - Ep Name.mp4", Some(15)),
            ("Season 2/02x03-04-15 - Ep Name.mp4", Some(15)),
            ("Season 1/4x01 - 20 hours[1080p].mkv", None),
            ("Show.Name.S03E02.480p.x264-GROUP.mkv", None),
            ("Show.Name.S01E05.1080p.WEB-DL.mkv", None),
            ("Season 1/series-s09e14-1080p.mkv", None),
            ("Season 1/series-s09e14-1080i.mkv", None),
            ("Show.Name.S01E05.x264-GROUP.mkv", None),
            ("Show.Name.1x02.480p.x264-GROUP.mkv", None),
            ("Season 1/S01E02 - 20 Hours.mkv", None),
        ];
        for (path, expected) in cases {
            let parsed = parse_episode_path(path).unwrap_or_else(|| panic!("failed to parse: {path}"));
            assert_eq!(parsed.ending_episode_number, *expected, "path={path}");
        }
    }

    #[test]
    fn resolution_is_not_left_as_the_episode_title() {
        let cases: &[(&str, Option<&str>)] = &[
            ("Show.Name.S03E02.480p.x264-GROUP.mkv", None),
            ("Show.Name.S01E05.1080p.WEB-DL.mkv", None),
            ("Season 1/series-s09e14-1080p.mkv", None),
            ("Show.Name.1x02.480p.x264-GROUP.mkv", None),
            ("Season 1/S01E02 - 20 Hours.mkv", Some("20 Hours")),
            ("Season 1/4x01 - 20 hours[1080p].mkv", Some("20 hours")),
            ("Season 1/Elementary - S01E23-E24-E26 - The Woman.mp4", Some("The Woman")),
            ("Season 2/02x03-04-15 - Ep Name.mp4", Some("Ep Name")),
            ("Season 25/The Simpsons.S25E09.Steal this episode.mp4", Some("Steal this episode")),
            ("Season 1/S01E02Pilot.mkv", Some("Pilot")),
            ("Season 1/1x02Pilot.mkv", Some("Pilot")),
        ];
        for (path, expected) in cases {
            let parsed = parse_episode_path(path).unwrap_or_else(|| panic!("failed to parse: {path}"));
            assert_eq!(parsed.title.as_deref(), *expected, "path={path}");
        }
    }

    #[test]
    fn language_tags_are_not_left_as_the_episode_title() {
        let cases: &[(&str, Option<&str>)] = &[
            ("Show.Name.S03E07.PL.AMZN.WEB-DL.H264-GROUP.mkv", None),
            ("Show.Name.S03E07.PL.AMZN.WEB-DL.H264.DDP5.1-GROUP.mkv", None),
            ("Show.Name.S02E01.HUN.ENG.1080p.WEB.mkv", None),
            ("Show.Name.S02E01.MULTi.1080p.mkv", None),
            ("Show.Name.S01E01.576p.x264-GROUP.mkv", None),
            ("Show.Name.S01E01.The.Pilot.PL.1080p.WEB-DL.mkv", Some("The Pilot")),
            ("Season 1/S01E03 - Attila the Hun.mkv", Some("Attila the Hun")),
        ];
        for (path, expected) in cases {
            let parsed = parse_episode_path(path).unwrap_or_else(|| panic!("failed to parse: {path}"));
            assert_eq!(parsed.title.as_deref(), *expected, "path={path}");
        }
    }

    #[test]
    fn parses_daily_and_seasons() {
        assert_eq!(parse_season_dir("Season 05"), Some(5));
        assert_eq!(parse_season_dir("Specials"), Some(0));
        assert_eq!(parse_season_dir("Season 2009"), Some(2009));

        let daily = parse_episode_path("The Daily Show 2020-05-14 Guest Name.mkv").unwrap();
        assert_eq!(daily.air_date, Some((2020, 5, 14)));
        assert_eq!(daily.series_name.as_deref(), Some("The Daily Show"));
    }

    #[test]
    fn resolves_series_folders_matching_jellyfin_rules() {
        let numeric = resolve_series_name("1923 (2022)");
        assert_eq!(numeric.name, "1923");
        assert_eq!(numeric.year, Some(2022));

        let acronym = resolve_series_name("Marvel's.Agents.of.S.H.I.E.L.D.");
        assert_eq!(acronym.name, "Marvel's Agents of S.H.I.E.L.D.");
        assert_eq!(acronym.year, None);

        let tagged = resolve_series_name("Cyberpunk Edgerunners (2022) [tmdbid-105248]");
        assert_eq!(tagged.name, "Cyberpunk Edgerunners");
        assert_eq!(tagged.year, Some(2022));
        assert_eq!(tagged.provider_ids.get("Tmdb").map(String::as_str), Some("105248"));

        let torrent = resolve_series_name("Cyberpunk.Edgerunners.S01.1080p.WEB-DL");
        assert_eq!(torrent.name, "Cyberpunk Edgerunners");
    }
}
