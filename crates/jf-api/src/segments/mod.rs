//! Media segments (Intro, Outro, Recap, Preview, Commercial, Unknown): stored ones from the
//! segment providers (chapter names, plugins), the API and imports, merged with those the
//! item's chapter names give, as `/MediaSegments` and `HasSegments` report them.

pub mod chapters;
pub mod extract;

use std::collections::HashMap;

use jf_db::{normalize_id, ItemRow, LibraryRow, MediaSegmentDto, MediaSegmentRow};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use chapters::{ChapterMatcher, ChapterPatterns};

use crate::dto::BaseItemDto;
use crate::error::ApiError;
use crate::state::AppState;

/// Upstream's `MediaSegmentType` names, by number.
pub const SEGMENT_TYPES: [&str; 6] = ["Unknown", "Commercial", "Preview", "Recap", "Outro", "Intro"];

/// Provider id of the built-in chapter provider's segments.
pub const CHAPTERS_PROVIDER: &str = "chapters";
/// Provider id of segments set with `POST /MediaSegments/{itemId}`.
pub const API_PROVIDER: &str = "api";
/// Provider ids of imported segments start with this, followed by upstream's provider id.
pub const IMPORT_PROVIDER_PREFIX: &str = "import:";
/// The built-in provider's name, as `DisabledMediaSegmentProviders` lists it.
pub const CHAPTERS_PROVIDER_NAME: &str = "Chapter Names";

/// The segment providers a library can turn off, by provider name: chapter names, the running
/// plugins with the `segments` capability, and imported segments when there are any.
pub async fn provider_names(state: &AppState) -> Vec<String> {
    let plugins = state.plugins.active().await;
    let with_segments = plugins.into_iter().filter(|p| p.capabilities.contains(&jf_plugin_sdk::Capability::Segments));
    let mut names: Vec<String> =
        std::iter::once(CHAPTERS_PROVIDER_NAME.to_owned()).chain(with_segments.map(|p| p.provider_name)).collect();
    if state.db.has_imported_segments().await.unwrap_or(false) {
        names.push(IMPORT_PROVIDER_NAME.to_owned());
    }
    names
}

/// The provider name that turns imported segments off in `DisabledMediaSegmentProviders`.
pub const IMPORT_PROVIDER_NAME: &str = "Jellyfin Import";

/// Provider id of a plugin's segments.
pub fn plugin_provider(plugin_id: &str) -> String {
    format!("plugin:{plugin_id}")
}

/// A segment type's name from its name in any case, or from upstream's number for it.
pub fn parse_segment_type(raw: &str) -> Option<&'static str> {
    let raw = raw.trim();
    if let Ok(n) = raw.parse::<usize>() {
        return SEGMENT_TYPES.get(n).copied();
    }
    SEGMENT_TYPES.iter().find(|t| t.eq_ignore_ascii_case(raw)).copied()
}

/// A segment's id: a GUID made from its item, provider, type and span, so that the same
/// segment has the same id on every request and every run.
pub fn segment_id(item_id: &str, provider: &str, segment_type: &str, start_ticks: i64, end_ticks: i64) -> String {
    let key = format!("{}|{provider}|{segment_type}|{start_ticks}|{end_ticks}", normalize_id(item_id));
    let digest = Sha256::digest(key.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // An RFC 9562 version 8 (custom) UUID.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).simple().to_string()
}

/// The segment part of a library's options, stored with the provider part in
/// `libraries.options_json`. `DisabledMediaSegmentProviders` is upstream's; the chapter
/// patterns are jellyfin-rust's own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[derive(utoipa::ToSchema)]
pub struct SegmentOptions {
    /// Segment provider names (case-insensitive) this library does not use; `None` when a save
    /// left the list out (the stored one is kept).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled_media_segment_providers: Option<Vec<String>>,
    /// `None` while the library uses the default patterns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapter_segment_patterns: Option<ChapterPatterns>,
}

impl SegmentOptions {
    pub fn from_library(library: &LibraryRow) -> SegmentOptions {
        serde_json::from_str(&library.options_json).unwrap_or_default()
    }

    pub fn is_disabled(&self, provider_name: &str) -> bool {
        self.disabled_media_segment_providers.iter().flatten().any(|d| d.trim().eq_ignore_ascii_case(provider_name))
    }

    pub fn chapters_enabled(&self) -> bool {
        !self.is_disabled(CHAPTERS_PROVIDER_NAME)
    }

    pub fn patterns(&self) -> ChapterPatterns {
        self.chapter_segment_patterns.clone().unwrap_or_default()
    }

    /// The compiled chapter patterns; the defaults when the stored ones do not compile.
    pub fn matcher(&self) -> ChapterMatcher {
        self.patterns().compile().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "stored chapter segment patterns are invalid, using the defaults");
            ChapterMatcher::default()
        })
    }

    /// As responses show them: with the disabled list and the patterns in use filled in.
    pub fn effective(&self) -> SegmentOptions {
        SegmentOptions {
            disabled_media_segment_providers: Some(self.disabled_media_segment_providers.clone().unwrap_or_default()),
            chapter_segment_patterns: Some(self.patterns()),
        }
    }
}

/// The JSON stored in `libraries.options_json` for a library's provider and segment options.
/// The disabled segment providers and the chapter patterns, when left out, keep `stored`'s
/// (clients that do not know them keep them as they are); patterns equal to the defaults are
/// stored as "the defaults", so the library follows later changes to them; other patterns must
/// compile.
pub fn library_options_json(
    providers: &crate::providers::ProviderOptions,
    mut segments: SegmentOptions,
    stored: Option<&LibraryRow>,
) -> Result<String, ApiError> {
    if segments.disabled_media_segment_providers.is_none() {
        segments.disabled_media_segment_providers =
            stored.and_then(|lib| SegmentOptions::from_library(lib).disabled_media_segment_providers);
    }
    match &segments.chapter_segment_patterns {
        // The defaults, as a client that shows them sends them back: keep following them.
        Some(patterns) if *patterns == ChapterPatterns::default() => {
            segments.chapter_segment_patterns = None;
        }
        Some(patterns) => {
            patterns.compile().map_err(ApiError::BadRequest)?;
        }
        None => {
            segments.chapter_segment_patterns =
                stored.and_then(|lib| SegmentOptions::from_library(lib).chapter_segment_patterns);
        }
    }
    let mut value = serde_json::to_value(providers).map_err(anyhow::Error::from)?;
    if let (Some(obj), serde_json::Value::Object(seg)) =
        (value.as_object_mut(), serde_json::to_value(&segments).map_err(anyhow::Error::from)?)
    {
        obj.extend(seg);
    }
    Ok(value.to_string())
}

/// What deciding which stored segments count needs: the library's options and the plugins'
/// provider names, by plugin id.
pub struct Visibility<'a> {
    pub options: &'a SegmentOptions,
    pub plugin_names: &'a HashMap<String, String>,
}

impl Visibility<'_> {
    /// Whether segments the provider stored count. The chapter provider's never do: the
    /// segments its chapter names give now take their place. A plugin's count while it is
    /// installed and not disabled (see [`plugin_names`]) and the library uses it.
    pub fn counts(&self, provider_id: &str) -> bool {
        if provider_id == CHAPTERS_PROVIDER {
            return false;
        }
        if provider_id.starts_with(IMPORT_PROVIDER_PREFIX) {
            return !self.options.is_disabled(IMPORT_PROVIDER_NAME);
        }
        match provider_id.strip_prefix("plugin:") {
            Some(id) => self.plugin_names.get(id).is_some_and(|name| !self.options.is_disabled(name)),
            None => true,
        }
    }
}

/// Stored segments that count, merged with the chapter segments (when the library uses chapter
/// names), by start. A stored segment (from a plugin, an import or the API) takes the place of
/// the chapter segments of its type that it overlaps; stored segments of the same type and span
/// are listed once.
pub fn merge(stored: Vec<MediaSegmentRow>, chapters: Vec<MediaSegmentDto>, vis: &Visibility<'_>) -> Vec<MediaSegmentDto> {
    let mut out: Vec<MediaSegmentDto> = Vec::new();
    for seg in stored.into_iter().filter(|r| vis.counts(&r.provider_id)).map(|r| r.segment) {
        let repeat = out.iter().any(|s| {
            s.segment_type == seg.segment_type && s.start_ticks == seg.start_ticks && s.end_ticks == seg.end_ticks
        });
        if !repeat {
            out.push(seg);
        }
    }
    if vis.options.chapters_enabled() {
        let overlapped = |seg: &MediaSegmentDto| {
            out.iter().any(|s| {
                s.segment_type == seg.segment_type && s.start_ticks < seg.end_ticks && seg.start_ticks < s.end_ticks
            })
        };
        let kept: Vec<MediaSegmentDto> = chapters.into_iter().filter(|seg| !overlapped(seg)).collect();
        out.extend(kept);
    }
    out.sort_by(|a, b| (a.start_ticks, a.end_ticks).cmp(&(b.start_ticks, b.end_ticks)));
    out
}

/// The provider name (the manifest's `providerName`, or the plugin's name) of every installed
/// plugin an admin has not disabled, by plugin id. A plugin that is stopped or restarting is
/// listed, so a library that turns it off keeps its segments hidden meanwhile; a plugin that is
/// disabled, uninstalled or whose folder is gone is not, so its stored segments stop counting.
pub async fn plugin_names(state: &AppState) -> Result<HashMap<String, String>, ApiError> {
    let plugins = state.db.list_plugins().await?;
    Ok(plugins
        .into_iter()
        .filter(|p| !matches!(p.status.as_str(), "Disabled" | "NotFound"))
        .map(|p| {
            let provider = serde_json::from_str::<serde_json::Value>(&p.manifest_json)
                .ok()
                .and_then(|m| m.get("providerName").and_then(|v| v.as_str()).map(str::to_owned))
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(p.name);
            (normalize_id(&p.id), provider)
        })
        .collect())
}

/// The item's segments, as `GET /MediaSegments/{itemId}` returns them (before its type filter).
pub async fn item_segments(state: &AppState, item: &ItemRow) -> Result<Vec<MediaSegmentDto>, ApiError> {
    let options = match state.db.get_library(&item.library_id).await? {
        Some(lib) => SegmentOptions::from_library(&lib),
        None => SegmentOptions::default(),
    };
    let names = plugin_names(state).await?;
    let stored = state.db.list_media_segment_rows(&item.id).await?;
    let chapters = if options.chapters_enabled() { options.matcher().segments(item) } else { Vec::new() };
    Ok(merge(stored, chapters, &Visibility { options: &options, plugin_names: &names }))
}

/// Sets `HasSegments` on the media sources of `dtos` (built from `rows`, in the same order).
pub async fn mark_has_segments(state: &AppState, rows: &[ItemRow], dtos: &mut [BaseItemDto]) -> Result<(), ApiError> {
    let ids: Vec<String> = rows
        .iter()
        .zip(dtos.iter())
        .filter(|(_, dto)| !dto.media_sources.is_empty())
        .map(|(row, _)| row.id.clone())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let stored = state.db.segment_providers_for_items(&ids).await?;
    let names = plugin_names(state).await?;
    let mut libraries: HashMap<String, (SegmentOptions, ChapterMatcher)> = HashMap::new();
    for (row, dto) in rows.iter().zip(dtos.iter_mut()) {
        if dto.media_sources.is_empty() {
            continue;
        }
        if !libraries.contains_key(&row.library_id) {
            let options = match state.db.get_library(&row.library_id).await? {
                Some(lib) => SegmentOptions::from_library(&lib),
                None => SegmentOptions::default(),
            };
            let matcher = options.matcher();
            libraries.insert(row.library_id.clone(), (options, matcher));
        }
        let (options, matcher) = &libraries[&row.library_id];
        let vis = Visibility { options, plugin_names: &names };
        let has = stored.get(&row.id).is_some_and(|providers| providers.iter().any(|p| vis.counts(p)))
            || (options.chapters_enabled() && row.chapters_json != "[]" && !matcher.segments(row).is_empty());
        for source in &mut dto.media_sources {
            source.has_segments = has;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_ids_are_stable_guids() {
        let id = segment_id("0123456789ABCDEF0123456789abcdef", CHAPTERS_PROVIDER, "Intro", 10, 20);
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert!(uuid::Uuid::parse_str(&id).is_ok());
        assert_eq!(&id[12..13], "8", "version 8");
        assert_eq!(id, segment_id("01234567-89ab-cdef-0123-456789abcdef", CHAPTERS_PROVIDER, "Intro", 10, 20));
        assert_ne!(id, segment_id("0123456789abcdef0123456789abcdef", CHAPTERS_PROVIDER, "Intro", 10, 21));
        assert_ne!(id, segment_id("0123456789abcdef0123456789abcdef", API_PROVIDER, "Intro", 10, 20));
    }

    #[test]
    fn segment_types_by_name_or_number() {
        assert_eq!(parse_segment_type("intro"), Some("Intro"));
        assert_eq!(parse_segment_type(" Unknown "), Some("Unknown"));
        assert_eq!(parse_segment_type("5"), Some("Intro"));
        assert_eq!(parse_segment_type("0"), Some("Unknown"));
        assert_eq!(parse_segment_type("6"), None);
        assert_eq!(parse_segment_type("Credits"), None);
    }

    #[test]
    fn options_read_the_library_json() {
        let lib = LibraryRow {
            options_json: r#"{"MetadataFetcherOrder":["TVMaze"],"DisabledMediaSegmentProviders":["chapter names"]}"#.into(),
            ..test_library()
        };
        let opts = SegmentOptions::from_library(&lib);
        assert!(!opts.chapters_enabled(), "names match in any case");
        assert_eq!(opts.patterns(), ChapterPatterns::default());
        assert_eq!(opts.effective().chapter_segment_patterns, Some(ChapterPatterns::default()));
        let none = SegmentOptions::from_library(&test_library());
        assert!(none.chapters_enabled());
        assert_eq!(serde_json::to_value(&none).unwrap(), serde_json::json!({}));
        assert_eq!(serde_json::to_value(none.effective()).unwrap()["DisabledMediaSegmentProviders"], serde_json::json!([]));
    }

    #[test]
    fn invalid_stored_patterns_fall_back_to_the_defaults() {
        let opts = SegmentOptions {
            chapter_segment_patterns: Some(ChapterPatterns { intro: "(".into(), ..Default::default() }),
            ..Default::default()
        };
        assert_eq!(opts.matcher().classify("Intro", 0, None), Some("Intro"));
    }

    fn row(provider: &str, t: &str, start: i64, end: i64) -> MediaSegmentRow {
        MediaSegmentRow {
            segment: MediaSegmentDto {
                id: segment_id("item", provider, t, start, end),
                item_id: "item".into(),
                segment_type: t.into(),
                start_ticks: start,
                end_ticks: end,
            },
            provider_id: provider.into(),
        }
    }

    fn spans(segs: &[MediaSegmentDto]) -> Vec<(&str, i64)> {
        segs.iter().map(|s| (s.segment_type.as_str(), s.start_ticks)).collect()
    }

    #[test]
    fn merge_keeps_every_provider_and_replaces_stored_chapter_segments() {
        let names: HashMap<String, String> = [("p1".to_string(), "Intro DB".to_string())].into();
        let options = SegmentOptions::default();
        let vis = Visibility { options: &options, plugin_names: &names };
        let stored = vec![
            row(CHAPTERS_PROVIDER, "Intro", 10, 20),
            row("plugin:p1", "Outro", 90, 100),
            row(API_PROVIDER, "Unknown", 50, 60),
            row("import:abc", "Recap", 0, 5),
        ];
        let chapters = vec![row(CHAPTERS_PROVIDER, "Intro", 12, 22).segment, row(CHAPTERS_PROVIDER, "Outro", 90, 100).segment];
        let merged = merge(stored, chapters, &vis);
        assert_eq!(spans(&merged), [("Recap", 0), ("Intro", 12), ("Unknown", 50), ("Outro", 90)]);
    }

    #[test]
    fn stored_segments_replace_overlapping_chapter_segments_of_their_type() {
        let names = HashMap::new();
        let options = SegmentOptions::default();
        let vis = Visibility { options: &options, plugin_names: &names };
        let stored = vec![row(API_PROVIDER, "Intro", 22, 52)];
        let chapters = vec![
            row(CHAPTERS_PROVIDER, "Recap", 0, 20).segment,
            row(CHAPTERS_PROVIDER, "Intro", 20, 50).segment,
            row(CHAPTERS_PROVIDER, "Intro", 60, 70).segment,
            row(CHAPTERS_PROVIDER, "Outro", 50, 60).segment,
        ];
        let merged = merge(stored, chapters, &vis);
        assert_eq!(spans(&merged), [("Recap", 0), ("Intro", 22), ("Outro", 50), ("Intro", 60)]);
    }

    #[test]
    fn merge_leaves_out_disabled_providers() {
        let names: HashMap<String, String> = [("p1".to_string(), "Intro DB".to_string())].into();
        let options = SegmentOptions {
            disabled_media_segment_providers: Some(vec!["intro db".into(), CHAPTERS_PROVIDER_NAME.into()]),
            ..Default::default()
        };
        let vis = Visibility { options: &options, plugin_names: &names };
        let stored = vec![row("plugin:p1", "Outro", 90, 100), row("plugin:gone", "Intro", 10, 20)];
        let chapters = vec![row(CHAPTERS_PROVIDER, "Recap", 0, 5).segment];
        // An uninstalled plugin's segments are hidden too.
        assert!(merge(stored, chapters, &vis).is_empty());
    }

    #[test]
    fn imported_segments_are_turned_off_by_their_provider_name() {
        let names = HashMap::new();
        let options = SegmentOptions {
            disabled_media_segment_providers: Some(vec!["jellyfin import".into()]),
            ..Default::default()
        };
        let vis = Visibility { options: &options, plugin_names: &names };
        let stored = vec![row("import:abc", "Intro", 10, 20), row(API_PROVIDER, "Outro", 90, 100)];
        assert_eq!(spans(&merge(stored, vec![], &vis)), [("Outro", 90)]);
    }

    #[test]
    fn stored_options_keep_patterns_left_out_and_refuse_bad_ones() {
        let providers = crate::providers::ProviderOptions {
            disabled_metadata_fetchers: vec!["TVMaze".into()],
            ..Default::default()
        };
        let edited = ChapterPatterns { intro: "^chapter 1$".into(), ..Default::default() };
        let stored = LibraryRow {
            options_json: serde_json::json!({ "ChapterSegmentPatterns": edited }).to_string(),
            ..test_library()
        };
        let json = library_options_json(&providers, SegmentOptions::default(), Some(&stored)).unwrap();
        let back = LibraryRow { options_json: json, ..test_library() };
        assert_eq!(SegmentOptions::from_library(&back).chapter_segment_patterns, Some(edited));
        assert_eq!(crate::providers::ProviderOptions::from_library(&back), providers);

        let bad = SegmentOptions {
            chapter_segment_patterns: Some(ChapterPatterns { recap: "[".into(), ..Default::default() }),
            ..Default::default()
        };
        assert!(matches!(library_options_json(&providers, bad, Some(&stored)), Err(ApiError::BadRequest(_))));

        // A save without the disabled list keeps the stored one; an empty list clears it.
        let off = LibraryRow {
            options_json: serde_json::json!({ "DisabledMediaSegmentProviders": [CHAPTERS_PROVIDER_NAME] }).to_string(),
            ..test_library()
        };
        let kept = library_options_json(&providers, SegmentOptions::default(), Some(&off)).unwrap();
        assert!(!SegmentOptions::from_library(&LibraryRow { options_json: kept, ..test_library() }).chapters_enabled());
        let cleared = SegmentOptions { disabled_media_segment_providers: Some(vec![]), ..Default::default() };
        let json = library_options_json(&providers, cleared, Some(&off)).unwrap();
        assert!(SegmentOptions::from_library(&LibraryRow { options_json: json, ..test_library() }).chapters_enabled());

        // The defaults sent back (as the web editor does) mean "use the defaults".
        let defaults = SegmentOptions { chapter_segment_patterns: Some(ChapterPatterns::default()), ..Default::default() };
        let json = library_options_json(&providers, defaults, Some(&stored)).unwrap();
        let back = LibraryRow { options_json: json, ..test_library() };
        assert_eq!(SegmentOptions::from_library(&back).chapter_segment_patterns, None);
    }

    fn test_library() -> LibraryRow {
        LibraryRow {
            id: "lib".into(),
            name: "Shows".into(),
            collection_type: "tvshows".into(),
            paths_json: "[]".into(),
            created_at: String::new(),
            options_json: "{}".into(),
        }
    }
}
