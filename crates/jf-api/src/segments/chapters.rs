//! The built-in segment provider: chapter names matched against each library's patterns.

use jf_db::{ItemRow, MediaSegmentDto};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use super::{segment_id, CHAPTERS_PROVIDER};

/// The longest pattern an admin may save.
pub const MAX_PATTERN_LEN: usize = 1000;

/// One regular expression per segment type, matched case-insensitively against chapter names;
/// an empty one matches nothing. The defaults start from upstream's chapter segments plugin,
/// with short tokens ("OP", "ED", "ad", "break", "sponsor", "theme") matching only whole
/// names so that "Ed's story" or "Theme park" are not segments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[derive(utoipa::ToSchema)]
pub struct ChapterPatterns {
    pub intro: String,
    pub outro: String,
    pub recap: String,
    pub preview: String,
    pub commercial: String,
}

impl Default for ChapterPatterns {
    fn default() -> Self {
        Self {
            intro: r"\b(intro|opening|title sequence)\b|^(op ?\d*|(main |opening )?theme( song)?)$".into(),
            outro: r"\b(outro|ending|credits|closing)\b|^(ed ?\d*|end)$".into(),
            recap: r"\b(recap|previously on|last time on|the story so far)\b|^last on\b".into(),
            preview: r"\b(preview|next time|next episode|sneak peek|coming up)\b|^next on\b".into(),
            commercial: r"\b(commercials?|advert|advertisement|ad break|intermission)\b|^(ads?|break|sponsor(ed|ship)?)$"
                .into(),
        }
    }
}

impl ChapterPatterns {
    /// Each type with its pattern, in the order they are tried: a name that several match gets
    /// the first type ("Opening Credits" is an Intro, "Recap and Intro" a Recap).
    fn by_type(&self) -> [(&'static str, &str); 5] {
        [
            ("Recap", &self.recap),
            ("Preview", &self.preview),
            ("Commercial", &self.commercial),
            ("Intro", &self.intro),
            ("Outro", &self.outro),
        ]
    }

    /// The compiled patterns, or why one of them cannot be used.
    pub fn compile(&self) -> Result<ChapterMatcher, String> {
        let mut rules = Vec::new();
        for (segment_type, pattern) in self.by_type() {
            let pattern = pattern.trim();
            if pattern.is_empty() {
                continue;
            }
            if pattern.len() > MAX_PATTERN_LEN {
                return Err(format!("The {segment_type} pattern is longer than {MAX_PATTERN_LEN} characters"));
            }
            let re = RegexBuilder::new(pattern)
                .case_insensitive(true)
                .size_limit(1 << 20)
                .build()
                .map_err(|e| format!("The {segment_type} pattern is not a valid regular expression: {e}"))?;
            rules.push((segment_type, re));
        }
        Ok(ChapterMatcher { rules })
    }
}

/// A library's chapter patterns, compiled.
#[derive(Debug, Clone)]
pub struct ChapterMatcher {
    rules: Vec<(&'static str, Regex)>,
}

impl Default for ChapterMatcher {
    fn default() -> Self {
        ChapterPatterns::default().compile().expect("the default patterns compile")
    }
}

/// Shortest segment a chapter gives, in ticks (one second).
const MIN_SEGMENT_TICKS: i64 = 10_000_000;

/// How long the last chapter lasts when the runtime is unknown, in ticks.
const LAST_CHAPTER_TICKS: i64 = 90 * 10_000_000;

impl ChapterMatcher {
    /// The segment type of a chapter: the first type whose pattern matches its name. An Intro
    /// must start in the first half of the runtime and an Outro in the second half; a chapter
    /// that fails this tries the types after it.
    pub fn classify(&self, name: &str, start_ticks: i64, runtime_ticks: Option<i64>) -> Option<&'static str> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let half = runtime_ticks.filter(|&rt| rt > 0).map(|rt| rt / 2);
        self.rules
            .iter()
            .filter(|(_, re)| re.is_match(name))
            .map(|(segment_type, _)| *segment_type)
            .find(|segment_type| match *segment_type {
                "Intro" => half.is_none_or(|h| start_ticks <= h),
                "Outro" => half.is_none_or(|h| start_ticks >= h),
                _ => true,
            })
    }

    /// The item's segments from its chapters: each chapter whose name matches lasts until the
    /// next chapter starts, or until the end. Ids come from [`segment_id`], so they are the same
    /// on every request and every run.
    pub fn segments(&self, item: &ItemRow) -> Vec<MediaSegmentDto> {
        let chapters = item.chapters();
        let mut segments = Vec::new();
        for (idx, ch) in chapters.iter().enumerate() {
            let Some(segment_type) = self.classify(&ch.name, ch.start_position_ticks, item.runtime_ticks) else {
                continue;
            };
            let start = ch.start_position_ticks;
            let end = chapters
                .get(idx + 1)
                .map(|next| next.start_position_ticks)
                .or(item.runtime_ticks)
                .unwrap_or(start + LAST_CHAPTER_TICKS);
            if start >= 0 && end >= start + MIN_SEGMENT_TICKS {
                segments.push(MediaSegmentDto {
                    id: segment_id(&item.id, CHAPTERS_PROVIDER, segment_type, start, end),
                    item_id: item.id.clone(),
                    segment_type: segment_type.to_string(),
                    start_ticks: start,
                    end_ticks: end,
                });
            }
        }
        segments
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jf_db::ChapterInfo;

    const S: i64 = 10_000_000;

    fn episode(id: &str, chapters: &[(i64, &str)], runtime_secs: i64) -> ItemRow {
        let chapters: Vec<ChapterInfo> = chapters
            .iter()
            .map(|(s, name)| ChapterInfo { start_position_ticks: s * S, name: name.to_string() })
            .collect();
        ItemRow {
            id: id.into(),
            item_type: "Episode".into(),
            chapters_json: serde_json::to_string(&chapters).unwrap(),
            runtime_ticks: Some(runtime_secs * S),
            ..Default::default()
        }
    }

    #[test]
    fn derives_intro_outro_recap_and_preview_from_chapters() {
        let item = episode(
            "ep1",
            &[(0, "Previously On"), (30, "Opening Credits"), (120, "Part 1"), (1300, "End Credits"), (1400, "Next Time")],
            1440,
        );
        let segs = ChapterMatcher::default().segments(&item);
        let spans: Vec<(&str, i64, i64)> =
            segs.iter().map(|s| (s.segment_type.as_str(), s.start_ticks / S, s.end_ticks / S)).collect();
        assert_eq!(
            spans,
            [("Recap", 0, 30), ("Intro", 30, 120), ("Outro", 1300, 1400), ("Preview", 1400, 1440)]
        );
        assert!(segs.iter().all(|s| s.item_id == "ep1"));
    }

    #[test]
    fn classifier_matches_upstream_names_and_anchors_short_tokens() {
        let m = ChapterMatcher::default();
        let rt = Some(1000);
        let c = |name: &str, start: i64| m.classify(name, start, rt);
        assert_eq!(c("Last time on Example Show", 0), Some("Recap"));
        assert_eq!(c("Previously On", 0), Some("Recap"));
        assert_eq!(c("Next on Example Show", 900), Some("Preview"));
        assert_eq!(c("Next Episode", 900), Some("Preview"));
        assert_eq!(c("Next time", 900), Some("Preview"));
        assert_eq!(c("Opening", 10), Some("Intro"));
        assert_eq!(c("OP", 10), Some("Intro"));
        assert_eq!(c("op2", 10), Some("Intro"));
        assert_eq!(c("Theme Song", 10), Some("Intro"));
        assert_eq!(c("ED", 900), Some("Outro"));
        assert_eq!(c("Ending", 900), Some("Outro"));
        assert_eq!(c("Credits", 900), Some("Outro"));
        assert_eq!(c("Sponsor", 300), Some("Commercial"));
        assert_eq!(c("Commercial Break", 300), Some("Commercial"));
        for name in ["Ed's story", "Theme park", "The Sponsor", "Opus", "Shadow", "Breaking point", "Edward", "Part A", ""] {
            assert_eq!(c(name, 600), None, "{name:?}");
        }
    }

    #[test]
    fn intro_and_outro_must_be_in_their_half() {
        let m = ChapterMatcher::default();
        assert_eq!(m.classify("Intro", 900, Some(1000)), None);
        assert_eq!(m.classify("Credits", 100, Some(1000)), None);
        assert_eq!(m.classify("Intro", 900, None), Some("Intro"), "without a runtime");
    }

    #[test]
    fn chapter_segment_ids_are_guids_that_stay_the_same() {
        let item = episode("0123456789abcdef0123456789abcdef", &[(0, "Intro"), (30, "Part 1")], 600);
        let m = ChapterMatcher::default();
        let first = m.segments(&item);
        assert_eq!(first.len(), 1);
        assert!(uuid::Uuid::parse_str(&first[0].id).is_ok());
        assert_eq!(first, m.segments(&item));
        let other = episode("fedcba9876543210fedcba9876543210", &[(0, "Intro"), (30, "Part 1")], 600);
        assert_ne!(first[0].id, m.segments(&other)[0].id);
    }

    #[test]
    fn edited_patterns_replace_the_defaults() {
        let patterns = ChapterPatterns {
            intro: "^chapter 01$".into(),
            outro: String::new(),
            ..Default::default()
        };
        let m = patterns.compile().unwrap();
        assert_eq!(m.classify("Chapter 01", 0, Some(1000)), Some("Intro"));
        assert_eq!(m.classify("Intro", 0, Some(1000)), None);
        assert_eq!(m.classify("Credits", 900, Some(1000)), None, "an empty pattern matches nothing");
        assert_eq!(m.classify("Recap", 0, Some(1000)), Some("Recap"));
    }

    #[test]
    fn invalid_patterns_are_refused() {
        let bad = ChapterPatterns { preview: "(unclosed".into(), ..Default::default() };
        assert!(bad.compile().unwrap_err().contains("Preview"));
        let long = ChapterPatterns { intro: "a".repeat(MAX_PATTERN_LEN + 1), ..Default::default() };
        assert!(long.compile().is_err());
    }

    #[test]
    fn short_or_unnamed_chapters_give_nothing() {
        let item = episode("ep", &[(0, "Intro"), (0, "Part 1"), (10, ""), (20, "Credits")], 20);
        assert!(ChapterMatcher::default().segments(&item).is_empty());
    }
}
