//! Trickplay settings: the server's [`TrickplayOptions`], with upstream Jellyfin's names and
//! defaults, stored as JSON under the config key [`CONFIG_KEY`]; and a library's
//! [`LibraryTrickplay`] switches, which are part of its options JSON.
//!
//! Earlier versions kept the dashboard's trickplay values in the `admin_config_json` blob, which
//! nothing read. [`migrate_admin_config`] moves them here once.

use jf_db::Db;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tracing::{info, warn};

/// The config key the server's options are stored under.
pub const CONFIG_KEY: &str = "trickplay_options";
/// The config key of the dashboard's settings blob.
const ADMIN_CONFIG_KEY: &str = "admin_config_json";

/// Shortest interval between two frames, in milliseconds (upstream's minimum).
pub const MIN_INTERVAL_MS: u32 = 1_000;
/// Longest interval between two frames, in milliseconds.
pub const MAX_INTERVAL_MS: u32 = 3_600_000;
/// Narrowest and widest frame width, in pixels.
pub const MIN_WIDTH: u32 = 32;
pub const MAX_WIDTH: u32 = 1_920;
/// Most widths generated per video.
pub const MAX_WIDTHS: usize = 8;
/// Most frames across or down a sheet.
pub const MAX_TILES: u32 = 20;
/// Largest sheet, in pixels, for frames as tall as they are wide. Taller frames are checked
/// again when the sheet is made.
pub const MAX_SHEET_PIXELS: u64 = 64 * 1024 * 1024;
/// Most decoding threads (0 lets the decoder choose).
pub const MAX_THREADS: u32 = 64;

/// Whether a library scan waits for the trickplay images of the videos it found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScanBehavior {
    /// The scan waits until they are made.
    Blocking,
    /// The scan queues them and finishes.
    #[default]
    NonBlocking,
}

/// The CPU priority of the worker that makes trickplay images, by upstream's
/// `ProcessPriorityClass` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProcessPriority {
    RealTime,
    High,
    AboveNormal,
    Normal,
    #[default]
    BelowNormal,
    Idle,
}

impl ProcessPriority {
    /// The nice value of the worker, as .NET sets it for the class on Unix. Raising the
    /// priority above normal needs privileges the server usually lacks; the worker then runs at
    /// normal priority.
    pub fn nice(self) -> i32 {
        match self {
            Self::RealTime => -19,
            Self::High => -11,
            Self::AboveNormal => -6,
            Self::Normal => 0,
            Self::BelowNormal => 10,
            Self::Idle => 19,
        }
    }
}

/// The server's trickplay options (upstream `TrickplayOptions`).
///
/// `EnableHwEncoding` and `Qscale` are kept for upstream clients but change nothing: frames go
/// straight from the decoder into the sheets, with no intermediate JPEGs to encode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct TrickplayOptions {
    pub enable_hw_acceleration: bool,
    pub enable_hw_encoding: bool,
    pub enable_key_frame_only_extraction: bool,
    pub scan_behavior: ScanBehavior,
    pub process_priority: ProcessPriority,
    /// Milliseconds between two frames.
    pub interval: u32,
    /// The frame widths to make sheets for, in pixels.
    pub width_resolutions: Vec<u32>,
    /// Frames across a sheet.
    pub tile_width: u32,
    /// Frames down a sheet.
    pub tile_height: u32,
    pub qscale: u32,
    /// JPEG quality of the sheets, 1–100.
    pub jpeg_quality: u32,
    /// Decoding threads; 0 lets the decoder choose.
    pub process_threads: u32,
}

impl Default for TrickplayOptions {
    fn default() -> Self {
        Self {
            enable_hw_acceleration: false,
            enable_hw_encoding: false,
            enable_key_frame_only_extraction: false,
            scan_behavior: ScanBehavior::NonBlocking,
            process_priority: ProcessPriority::BelowNormal,
            interval: 10_000,
            width_resolutions: vec![320],
            tile_width: 10,
            tile_height: 10,
            qscale: 4,
            jpeg_quality: 90,
            process_threads: 1,
        }
    }
}

impl TrickplayOptions {
    /// The options with their widths sorted and without duplicates, or why they are invalid.
    pub fn validated(mut self) -> Result<Self, String> {
        self.width_resolutions.sort_unstable();
        self.width_resolutions.dedup();
        if !(MIN_INTERVAL_MS..=MAX_INTERVAL_MS).contains(&self.interval) {
            return Err(format!(
                "Interval must be between {MIN_INTERVAL_MS} and {MAX_INTERVAL_MS} ms"
            ));
        }
        if self.width_resolutions.is_empty() || self.width_resolutions.len() > MAX_WIDTHS {
            return Err(format!("WidthResolutions must list 1 to {MAX_WIDTHS} widths"));
        }
        for &tiles in &[self.tile_width, self.tile_height] {
            if !(1..=MAX_TILES).contains(&tiles) {
                return Err(format!("TileWidth and TileHeight must be between 1 and {MAX_TILES}"));
            }
        }
        for &width in &self.width_resolutions {
            if !valid_width(width) {
                return Err(format!(
                    "Widths must be even and between {MIN_WIDTH} and {MAX_WIDTH} px, not {width}"
                ));
            }
            let side = u64::from(width);
            let pixels = side * u64::from(self.tile_width) * side * u64::from(self.tile_height);
            if pixels > MAX_SHEET_PIXELS {
                return Err(format!(
                    "A sheet of {}x{} frames {width} px wide is too large",
                    self.tile_width, self.tile_height
                ));
            }
        }
        if !(1..=100).contains(&self.jpeg_quality) {
            return Err("JpegQuality must be between 1 and 100".into());
        }
        if !(2..=31).contains(&self.qscale) {
            return Err("Qscale must be between 2 and 31".into());
        }
        if self.process_threads > MAX_THREADS {
            return Err(format!("ProcessThreads must be between 0 and {MAX_THREADS}"));
        }
        Ok(self)
    }

    /// The options in `json`, validated.
    pub fn from_json(json: &Value) -> Result<Self, String> {
        serde_json::from_value::<Self>(json.clone())
            .map_err(|e| format!("Invalid TrickplayOptions: {e}"))?
            .validated()
    }
}

fn valid_width(width: u32) -> bool {
    width % 2 == 0 && (MIN_WIDTH..=MAX_WIDTH).contains(&width)
}

/// The server's trickplay options; the defaults when none are stored or the stored ones are
/// not valid.
pub async fn load(db: &Db) -> Result<TrickplayOptions, sqlx::Error> {
    let Some(raw) = db.get_config(CONFIG_KEY).await? else {
        return Ok(TrickplayOptions::default());
    };
    let parsed = serde_json::from_str::<Value>(&raw)
        .map_err(|e| e.to_string())
        .and_then(|v| TrickplayOptions::from_json(&v));
    Ok(parsed.unwrap_or_else(|e| {
        warn!(error = %e, "stored trickplay options are not valid, using the defaults");
        TrickplayOptions::default()
    }))
}

/// Stores `options`, which the caller has validated.
pub async fn save(db: &Db, options: &TrickplayOptions) -> Result<(), sqlx::Error> {
    let json = serde_json::to_string(options).unwrap_or_else(|_| "{}".into());
    db.set_config(CONFIG_KEY, &json).await
}

/// A library's trickplay switches (upstream `LibraryOptions` names), all off by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[derive(utoipa::ToSchema)]
pub struct LibraryTrickplay {
    /// Make trickplay images for the library's videos (the scheduled task does).
    pub enable_trickplay_image_extraction: bool,
    /// Also make them right after a library scan.
    pub extract_trickplay_images_during_library_scan: bool,
    /// Keep them in a `<file name>.trickplay` folder next to each video rather than in the
    /// server's data folder.
    pub save_trickplay_with_media: bool,
}

/// The trickplay values of the old blob, and the per-library ones under `library_settings`.
const ADMIN_KEYS: [&str; 12] = [
    "trickplay_hw_decoding",
    "trickplay_hw_mjpeg",
    "trickplay_keyframes_only",
    "trickplay_scan_behavior",
    "trickplay_process_priority",
    "trickplay_image_interval",
    "trickplay_width_resolutions",
    "trickplay_tile_width",
    "trickplay_tile_height",
    "trickplay_jpeg_quality",
    "trickplay_qscale",
    "trickplay_threads",
];
const ADMIN_LIBRARY_KEYS: [&str; 3] = [
    "enable_trickplay",
    "extract_trickplay_during_scan",
    "save_trickplay_next_to_media",
];

/// Removes the trickplay values from the dashboard's settings blob; true if there were any.
pub fn strip_admin_trickplay(blob: &mut Value) -> bool {
    let Some(map) = blob.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for key in ADMIN_KEYS {
        changed |= map.remove(key).is_some();
    }
    if let Some(libraries) = map.get_mut("library_settings").and_then(Value::as_object_mut) {
        for settings in libraries.values_mut().filter_map(Value::as_object_mut) {
            for key in ADMIN_LIBRARY_KEYS {
                changed |= settings.remove(key).is_some();
            }
        }
    }
    changed
}

/// The server's options from the old blob: each value that is there and valid, the default for
/// the rest.
pub fn options_from_admin_config(blob: &Map<String, Value>) -> TrickplayOptions {
    let defaults = TrickplayOptions::default();
    let flag = |key: &str, default: bool| blob.get(key).and_then(Value::as_bool).unwrap_or(default);
    let number = |key: &str, default: u32, valid: &dyn Fn(u32) -> bool| {
        blob.get(key)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| valid(n))
            .unwrap_or(default)
    };
    // The dashboard's labels: "Non Blocking - queues ...", "Below Normal", ...
    let label = |key: &str| {
        blob.get(key)
            .and_then(Value::as_str)
            .map(|s| s.split(" - ").next().unwrap_or(s).replace(' ', ""))
    };
    let scan_behavior = match label("trickplay_scan_behavior").as_deref() {
        Some("Blocking") => ScanBehavior::Blocking,
        _ => defaults.scan_behavior,
    };
    let process_priority = label("trickplay_process_priority")
        .and_then(|name| serde_json::from_value(Value::String(name)).ok())
        .unwrap_or(defaults.process_priority);
    let mut widths: Vec<u32> = blob
        .get("trickplay_width_resolutions")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .split(',')
        .filter_map(|w| w.trim().parse().ok())
        .filter(|&w| valid_width(w))
        .collect();
    if widths.is_empty() {
        widths = defaults.width_resolutions.clone();
    }
    let options = TrickplayOptions {
        enable_hw_acceleration: flag("trickplay_hw_decoding", defaults.enable_hw_acceleration),
        enable_hw_encoding: flag("trickplay_hw_mjpeg", defaults.enable_hw_encoding),
        enable_key_frame_only_extraction: flag(
            "trickplay_keyframes_only",
            defaults.enable_key_frame_only_extraction,
        ),
        scan_behavior,
        process_priority,
        interval: number("trickplay_image_interval", defaults.interval, &|n| {
            (MIN_INTERVAL_MS..=MAX_INTERVAL_MS).contains(&n)
        }),
        width_resolutions: widths,
        tile_width: number("trickplay_tile_width", defaults.tile_width, &|n| (1..=MAX_TILES).contains(&n)),
        tile_height: number("trickplay_tile_height", defaults.tile_height, &|n| (1..=MAX_TILES).contains(&n)),
        qscale: number("trickplay_qscale", defaults.qscale, &|n| (2..=31).contains(&n)),
        jpeg_quality: number("trickplay_jpeg_quality", defaults.jpeg_quality, &|n| (1..=100).contains(&n)),
        process_threads: number("trickplay_threads", defaults.process_threads, &|n| n <= MAX_THREADS),
    };
    // Values valid alone can make a sheet too large together.
    options.clone().validated().or_else(|_| {
        TrickplayOptions {
            width_resolutions: defaults.width_resolutions.clone(),
            tile_width: defaults.tile_width,
            tile_height: defaults.tile_height,
            ..options
        }
        .validated()
    })
    .unwrap_or(defaults)
}

/// A library's switches from its entry in the old blob's `library_settings`.
fn library_from_admin_config(settings: &Value) -> LibraryTrickplay {
    let flag = |key: &str| settings.get(key).and_then(Value::as_bool).unwrap_or(false);
    LibraryTrickplay {
        enable_trickplay_image_extraction: flag("enable_trickplay"),
        extract_trickplay_images_during_library_scan: flag("extract_trickplay_during_scan"),
        save_trickplay_with_media: flag("save_trickplay_next_to_media"),
    }
}

/// Moves the trickplay values the dashboard saved in the old `AdminConfig` blob into the typed
/// settings, once: when no typed options are stored yet. Each library's switches (the blob keys
/// them by library name) go into its options, then the typed options are stored, and only then
/// does the blob lose its trickplay values, so an interrupted start loses nothing (a later one
/// strips what is left). Returns whether it moved them.
pub async fn migrate_admin_config(db: &Db) -> Result<bool, sqlx::Error> {
    let raw = db.get_config(ADMIN_CONFIG_KEY).await?;
    let mut blob: Value = raw
        .as_deref()
        .and_then(|r| serde_json::from_str(r).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Map::new()));
    let moved = db.get_config(CONFIG_KEY).await?.is_none();
    if moved {
        move_admin_config(db, &blob, raw.is_some()).await?;
    }
    if strip_admin_trickplay(&mut blob) {
        db.set_config(ADMIN_CONFIG_KEY, &blob.to_string()).await?;
    }
    Ok(moved)
}

/// Stores the typed options and each library's switches from the `AdminConfig` blob.
async fn move_admin_config(db: &Db, blob: &Value, had_blob: bool) -> Result<(), sqlx::Error> {
    let options = options_from_admin_config(blob.as_object().expect("an object"));

    if let Some(per_library) = blob.get("library_settings").and_then(Value::as_object) {
        for library in db.list_libraries().await? {
            let Some(settings) = per_library
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(&library.name))
                .map(|(_, settings)| settings)
            else {
                continue;
            };
            let switches = library_from_admin_config(settings);
            if switches == LibraryTrickplay::default() {
                continue;
            }
            let mut stored: Map<String, Value> =
                serde_json::from_str(&library.options_json).unwrap_or_default();
            if let Value::Object(fields) = serde_json::to_value(switches).unwrap_or_default() {
                stored.extend(fields);
            }
            let json = Value::Object(stored).to_string();
            db.set_library_options(&library.id, &json).await?;
            info!(library = %library.name, "moved the library's trickplay switches into its options");
        }
    }
    save(db, &options).await?;
    if had_blob {
        info!("moved the dashboard's trickplay settings into the server's trickplay options");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_are_valid() {
        assert_eq!(TrickplayOptions::default().validated(), Ok(TrickplayOptions::default()));
    }

    #[test]
    fn validation_bounds() {
        let with = |f: fn(&mut TrickplayOptions)| {
            let mut o = TrickplayOptions::default();
            f(&mut o);
            o.validated()
        };
        assert!(with(|o| o.interval = 1_000).is_ok());
        assert!(with(|o| o.interval = 999).is_err());
        assert!(with(|o| o.width_resolutions = vec![322, 320, 322]).is_ok_and(|o| o.width_resolutions == [320, 322]));
        assert!(with(|o| o.width_resolutions = vec![31]).is_err());
        assert!(with(|o| o.width_resolutions = vec![30]).is_err());
        assert!(with(|o| o.width_resolutions = vec![1_922]).is_err());
        assert!(with(|o| o.width_resolutions = (1..=9).map(|n| n * 64).collect()).is_err());
        assert!(with(|o| o.tile_width = 20).is_ok());
        assert!(with(|o| o.tile_height = 0).is_err());
        assert!(with(|o| o.jpeg_quality = 100).is_ok());
        assert!(with(|o| o.jpeg_quality = 0).is_err());
        assert!(with(|o| o.qscale = 32).is_err());
        assert!(with(|o| o.process_threads = 0).is_ok());
        assert!(with(|o| o.process_threads = 65).is_err());
        // 1920 px frames fit a 4x4 sheet, not a 5x5 one.
        assert!(with(|o| {
            o.width_resolutions = vec![1_920];
            o.tile_width = 4;
            o.tile_height = 4;
        })
        .is_ok());
        assert!(with(|o| {
            o.width_resolutions = vec![1_920];
            o.tile_width = 5;
            o.tile_height = 5;
        })
        .is_err());
    }

    #[test]
    fn unknown_enum_names_are_refused() {
        assert!(TrickplayOptions::from_json(&json!({ "ProcessPriority": "Lowest" })).is_err());
        assert!(TrickplayOptions::from_json(&json!({ "ScanBehavior": "Blocking" })).is_ok());
        // Missing fields take their defaults.
        assert_eq!(TrickplayOptions::from_json(&json!({})), Ok(TrickplayOptions::default()));
    }

    #[test]
    fn admin_values_that_make_a_sheet_too_large_fall_back() {
        let blob = json!({
            "trickplay_width_resolutions": "1920",
            "trickplay_tile_width": 10,
            "trickplay_tile_height": 10,
            "trickplay_image_interval": 2000
        });
        let options = options_from_admin_config(blob.as_object().unwrap());
        assert_eq!(options.width_resolutions, [320]);
        assert_eq!((options.tile_width, options.tile_height), (10, 10));
        assert_eq!(options.interval, 2000);
    }

    #[test]
    fn priorities_map_to_nice_values() {
        assert_eq!(ProcessPriority::default().nice(), 10);
        assert_eq!(ProcessPriority::Idle.nice(), 19);
        assert_eq!(ProcessPriority::Normal.nice(), 0);
    }

    #[test]
    fn stripping_leaves_other_values() {
        let mut blob = json!({
            "a": 1,
            "trickplay_qscale": 4,
            "library_settings": { "M": { "enabled": true, "enable_trickplay": true } }
        });
        assert!(strip_admin_trickplay(&mut blob));
        assert_eq!(blob, json!({ "a": 1, "library_settings": { "M": { "enabled": true } } }));
        assert!(!strip_admin_trickplay(&mut blob));
    }
}
