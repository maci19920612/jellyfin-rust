//! The protocol's messages: the JSON-RPC envelope and every method's parameters and results.
//!
//! Fields are camelCase on the wire. Every optional field is omitted when empty, so plugins only
//! send what they know.

use std::collections::BTreeMap;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// The protocol version this crate speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// Longest message, in bytes, either side accepts (one line of JSON).
pub const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

/// Method and notification names.
pub mod methods {
    pub const INITIALIZE: &str = "initialize";
    pub const CONFIGURE: &str = "configure";
    pub const SHUTDOWN: &str = "shutdown";
    pub const EXIT: &str = "exit";
    pub const METADATA_SEARCH: &str = "metadata.search";
    pub const METADATA_GET: &str = "metadata.get";
    pub const IMAGES_LIST: &str = "images.list";
    pub const EPISODES_LIST: &str = "episodes.list";
    pub const TASKS_RUN: &str = "tasks.run";
    pub const SEGMENTS_GET: &str = "segments.get";
    pub const CANCEL: &str = "$/cancelRequest";
    pub const PROGRESS: &str = "$/progress";
    pub const LOG: &str = "$/log";
}

/// JSON-RPC error codes, plus the protocol's own.
pub mod error_codes {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    /// The plugin needs settings (such as an API key) before it can answer.
    pub const NOT_CONFIGURED: i64 = -32001;
    /// The plugin's upstream service is rate limiting it; try again later.
    pub const RATE_LIMITED: i64 = -32002;
    pub const REQUEST_CANCELLED: i64 = -32800;
}

/// A request id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Num(i64),
    Str(String),
    /// Only in error responses to messages that could not be read.
    Null,
}

/// A JSON-RPC error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), data: None }
    }
    pub fn method_not_found(method: &str) -> Self {
        Self::new(error_codes::METHOD_NOT_FOUND, format!("method not found: {method}"))
    }
    pub fn invalid_params(message: String) -> Self {
        Self::new(error_codes::INVALID_PARAMS, message)
    }
    pub fn internal(message: String) -> Self {
        Self::new(error_codes::INTERNAL_ERROR, message)
    }
    pub fn not_configured(message: String) -> Self {
        Self::new(error_codes::NOT_CONFIGURED, message)
    }
    pub fn rate_limited(message: String) -> Self {
        Self::new(error_codes::RATE_LIMITED, message)
    }
    pub fn cancelled() -> Self {
        Self::new(error_codes::REQUEST_CANCELLED, "request cancelled")
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

/// One protocol message.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request { id: Id, method: String, params: Value },
    Notification { method: String, params: Value },
    Response { id: Id, result: Result<Value, RpcError> },
}

impl Serialize for Message {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut obj = Map::new();
        obj.insert("jsonrpc".into(), Value::from("2.0"));
        match self {
            Message::Request { id, method, params } => {
                obj.insert("id".into(), serde_json::to_value(id).map_err(serde::ser::Error::custom)?);
                obj.insert("method".into(), Value::from(method.as_str()));
                if !params.is_null() {
                    obj.insert("params".into(), params.clone());
                }
            }
            Message::Notification { method, params } => {
                obj.insert("method".into(), Value::from(method.as_str()));
                if !params.is_null() {
                    obj.insert("params".into(), params.clone());
                }
            }
            Message::Response { id, result } => {
                obj.insert("id".into(), serde_json::to_value(id).map_err(serde::ser::Error::custom)?);
                match result {
                    Ok(v) => {
                        obj.insert("result".into(), v.clone());
                    }
                    Err(e) => {
                        obj.insert(
                            "error".into(),
                            serde_json::to_value(e).map_err(serde::ser::Error::custom)?,
                        );
                    }
                }
            }
        }
        Value::Object(obj).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Value::Object(mut obj) = Value::deserialize(deserializer)? else {
            return Err(D::Error::custom("a message must be a JSON object"));
        };
        let id = match obj.remove("id") {
            None | Some(Value::Null) => None,
            Some(v) => Some(serde_json::from_value::<Id>(v).map_err(D::Error::custom)?),
        };
        let params = obj.remove("params").unwrap_or(Value::Null);
        if let Some(method) = obj.remove("method") {
            let Value::String(method) = method else {
                return Err(D::Error::custom("method must be a string"));
            };
            return Ok(match id {
                Some(id) => Message::Request { id, method, params },
                None => Message::Notification { method, params },
            });
        }
        if id.is_none() && obj.contains_key("error") {
            let err = serde_json::from_value::<RpcError>(obj.remove("error").unwrap_or_default())
                .map_err(D::Error::custom)?;
            return Ok(Message::Response { id: Id::Null, result: Err(err) });
        }
        let id = id.ok_or_else(|| D::Error::custom("a response needs an id"))?;
        if let Some(err) = obj.remove("error") {
            let err = serde_json::from_value::<RpcError>(err).map_err(D::Error::custom)?;
            return Ok(Message::Response { id, result: Err(err) });
        }
        match obj.remove("result") {
            Some(v) => Ok(Message::Response { id, result: Ok(v) }),
            None => Err(D::Error::custom("a message needs a method, a result or an error")),
        }
    }
}

/// The kinds of library items plugins can provide for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ItemKind {
    Series,
    Season,
    Episode,
    Movie,
    Person,
    BoxSet,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Series => "Series",
            ItemKind::Season => "Season",
            ItemKind::Episode => "Episode",
            ItemKind::Movie => "Movie",
            ItemKind::Person => "Person",
            ItemKind::BoxSet => "BoxSet",
        }
    }

    pub fn parse(s: &str) -> Option<ItemKind> {
        Some(match s {
            "Series" => ItemKind::Series,
            "Season" => ItemKind::Season,
            "Episode" => ItemKind::Episode,
            "Movie" => ItemKind::Movie,
            "Person" => ItemKind::Person,
            "BoxSet" => ItemKind::BoxSet,
            _ => return None,
        })
    }
}

/// Provider ids by provider key, such as `{"Tvdb": "81189", "Imdb": "tt0903747"}`.
pub type ProviderIds = BTreeMap<String, String>;

/// What a plugin can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Capability {
    Metadata,
    Images,
    EpisodeList,
    Tasks,
    /// `segments.get`: intros, credits and other segments of episodes and movies.
    Segments,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InitializeParams {
    pub protocol_version: u32,
    pub server: ServerInfo,
    pub settings: Value,
    pub metadata_language: String,
    pub metadata_country: String,
    pub data_dir: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InitializeResult {
    pub protocol_version: u32,
    pub capabilities: Vec<Capability>,
    /// False while the plugin cannot provide anything yet, for example without an API key.
    pub ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigureParams {
    pub settings: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchParams {
    pub kind: ItemKind,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_ids: ProviderIds,
    #[serde(default)]
    pub language: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteSearchResult {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub production_year: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub premiere_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_ids: ProviderIds,
}

/// The series an episode or season belongs to.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeriesRef {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_ids: ProviderIds,
    /// The series' episode display order, such as `dvd`; `None` for the provider's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_order: Option<String>,
}

/// What the server knows about an item it asks about.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Lookup {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_ids: ProviderIds,
    /// The file or folder name only, never a directory path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_index_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub premiere_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<SeriesRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetParams {
    pub kind: ItemKind,
    #[serde(default)]
    pub lookup: Lookup,
    #[serde(default)]
    pub language: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GetResult {
    pub item: Option<ItemMetadata>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PersonKind {
    #[default]
    Actor,
    GuestStar,
    Director,
    Writer,
    Producer,
}

impl PersonKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PersonKind::Actor => "Actor",
            PersonKind::GuestStar => "GuestStar",
            PersonKind::Director => "Director",
            PersonKind::Writer => "Writer",
            PersonKind::Producer => "Producer",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PersonInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// `Actor`, `GuestStar`, `Director`, `Writer` or `Producer`; `type` on the wire.
    #[serde(rename = "type")]
    pub kind: PersonKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_ids: ProviderIds,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i32>,
}

/// An item's metadata. Every field is optional: a plugin sends what it knows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ItemMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tagline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub production_year: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub premiere_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_date: Option<String>,
    /// `Continuing` or `Ended`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub air_days: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub air_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_ticks: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub official_rating: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub community_rating: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub studios: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub production_locations: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_ids: ProviderIds,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_index_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airs_before_season_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airs_before_episode_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airs_after_season_number: Option<i32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<PersonInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ImageType {
    #[default]
    Primary,
    Backdrop,
    Banner,
    Logo,
    Art,
    Thumb,
}

impl ImageType {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageType::Primary => "Primary",
            ImageType::Backdrop => "Backdrop",
            ImageType::Banner => "Banner",
            ImageType::Logo => "Logo",
            ImageType::Art => "Art",
            ImageType::Thumb => "Thumb",
        }
    }

    pub fn parse(s: &str) -> Option<ImageType> {
        Some(match s {
            "Primary" => ImageType::Primary,
            "Backdrop" => ImageType::Backdrop,
            "Banner" => ImageType::Banner,
            "Logo" => ImageType::Logo,
            "Art" => ImageType::Art,
            "Thumb" => ImageType::Thumb,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImagesParams {
    pub kind: ItemKind,
    #[serde(default)]
    pub lookup: Lookup,
    #[serde(default)]
    pub language: String,
    /// Image types wanted; empty for all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<ImageType>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteImage {
    #[serde(rename = "type")]
    pub image_type: ImageType,
    pub url: String,
    /// Two-letter language code; `None` for images without text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub community_rating: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vote_count: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EpisodesParams {
    pub series_provider_ids: ProviderIds,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_order: Option<String>,
    pub language: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EpisodeInfo {
    pub season_number: i32,
    pub episode_number: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub premiere_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_ids: ProviderIds,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airs_before_season_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airs_before_episode_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airs_after_season_number: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EpisodeListResult {
    pub seasons: Vec<i32>,
    pub episodes: Vec<EpisodeInfo>,
    /// Remove every existing missing-episode placeholder before adding the listed ones.
    pub remove_all_missing: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskRunParams {
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_utc: Option<String>,
    /// Token to put in `$/progress` notifications for this run.
    pub progress_token: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshTarget {
    pub kind: ItemKind,
    #[serde(default)]
    pub provider_ids: ProviderIds,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskRunResult {
    /// Items the server should refresh, found by provider id.
    pub refresh: Vec<RefreshTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProgressParams {
    pub token: String,
    pub percent: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogParams {
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelParams {
    pub id: Id,
}

/// Ticks (100 ns) per second, the unit of every time in the protocol.
pub const TICKS_PER_SECOND: i64 = 10_000_000;

/// Seconds as ticks, rounded to the nearest tick.
pub fn seconds_to_ticks(seconds: f64) -> i64 {
    (seconds * TICKS_PER_SECOND as f64).round() as i64
}

/// The kinds of media segments, as upstream Jellyfin names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SegmentType {
    #[default]
    Unknown,
    Commercial,
    Preview,
    Recap,
    Outro,
    Intro,
}

impl SegmentType {
    pub fn as_str(self) -> &'static str {
        match self {
            SegmentType::Unknown => "Unknown",
            SegmentType::Commercial => "Commercial",
            SegmentType::Preview => "Preview",
            SegmentType::Recap => "Recap",
            SegmentType::Outro => "Outro",
            SegmentType::Intro => "Intro",
        }
    }
}

/// A chapter of the item's file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChapterMarker {
    pub start_ticks: i64,
    pub name: String,
}

/// What the server knows about the item it asks for segments of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentsParams {
    pub kind: ItemKind,
    #[serde(default)]
    pub lookup: Lookup,
    /// The file's duration, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_ticks: Option<i64>,
    /// The file's chapters, by start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chapters: Vec<ChapterMarker>,
}

/// One segment of the item: a type and where it starts and ends.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentInfo {
    #[serde(rename = "type")]
    pub segment_type: SegmentType,
    pub start_ticks: i64,
    pub end_ticks: i64,
}

impl SegmentInfo {
    /// A segment from `start` to `end` seconds.
    pub fn from_seconds(segment_type: SegmentType, start: f64, end: f64) -> SegmentInfo {
        SegmentInfo { segment_type, start_ticks: seconds_to_ticks(start), end_ticks: seconds_to_ticks(end) }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SegmentsResult {
    pub segments: Vec<SegmentInfo>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn segments_use_upstream_type_names_and_ticks() {
        let seg = SegmentInfo::from_seconds(SegmentType::Intro, 20.0, 50.5);
        assert_eq!(
            serde_json::to_value(&seg).unwrap(),
            json!({ "type": "Intro", "startTicks": 200_000_000i64, "endTicks": 505_000_000i64 })
        );
        let back: SegmentsResult =
            serde_json::from_value(json!({ "segments": [{ "type": "Outro", "startTicks": 1, "endTicks": 2 }] })).unwrap();
        assert_eq!(back.segments[0].segment_type, SegmentType::Outro);
        assert_eq!(serde_json::to_value(Capability::Segments).unwrap(), json!("segments"));
        assert_eq!(seconds_to_ticks(1.5), 15_000_000);
    }

    #[test]
    fn segments_params_omit_what_is_unknown() {
        let p = SegmentsParams { kind: ItemKind::Movie, lookup: Lookup::default(), runtime_ticks: None, chapters: vec![] };
        assert_eq!(serde_json::to_value(&p).unwrap(), json!({ "kind": "Movie", "lookup": { "name": "" } }));
        let p: SegmentsParams = serde_json::from_value(json!({
            "kind": "Episode", "runtimeTicks": 10, "chapters": [{ "startTicks": 0, "name": "Intro" }]
        }))
        .unwrap();
        assert_eq!(p.chapters, [ChapterMarker { start_ticks: 0, name: "Intro".into() }]);
    }

    #[test]
    fn item_metadata_omits_empty_fields() {
        assert_eq!(serde_json::to_value(ItemMetadata::default()).unwrap(), json!({}));
    }

    #[test]
    fn capabilities_use_camel_case() {
        assert_eq!(serde_json::to_value(Capability::EpisodeList).unwrap(), json!("episodeList"));
        assert_eq!(serde_json::to_value(Capability::Metadata).unwrap(), json!("metadata"));
    }

    #[test]
    fn person_kind_field_is_named_type() {
        let p = PersonInfo { name: "A".into(), kind: PersonKind::GuestStar, ..Default::default() };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["type"], "GuestStar");
        assert!(v.get("kind").is_none());
        let back: PersonInfo = serde_json::from_value(json!({"name": "B", "type": "Director"})).unwrap();
        assert_eq!(back.kind, PersonKind::Director);
    }

    #[test]
    fn remote_image_type_field_is_named_type() {
        let img = RemoteImage {
            image_type: ImageType::Backdrop,
            url: "https://example.com/b.jpg".into(),
            ..Default::default()
        };
        let v = serde_json::to_value(&img).unwrap();
        assert_eq!(v["type"], "Backdrop");
        assert_eq!(v["url"], "https://example.com/b.jpg");
    }
}
