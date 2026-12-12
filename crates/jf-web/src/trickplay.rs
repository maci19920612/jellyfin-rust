//! The seek bar's trickplay preview: which sheet and tile shows the frame of a position, and
//! where the bubble that shows it goes. The player draws the bubble over the scrubber, as a
//! separate element; without trickplay data it shows none and the time label alone follows the
//! seek position.

use std::collections::HashMap;

use wasm_bindgen::JsCast;
use web_sys::HtmlElement;
use yew::prelude::*;

use crate::models::{BaseItemDto, TrickplayInfoDto};

/// The trickplay sheets the player uses for an item: one width of its media source.
#[derive(Debug, Clone, PartialEq)]
pub struct Trickplay {
    pub item_id: String,
    pub media_source_id: String,
    pub info: TrickplayInfoDto,
}

/// The width to use, as jellyfin-web picks it: the widest no wider than `max_px` (20 % of the
/// screen's width in device pixels), or the narrowest when all are wider.
pub fn pick_width(infos: &[TrickplayInfoDto], max_px: f64) -> Option<&TrickplayInfoDto> {
    let fitting = infos.iter().filter(|i| f64::from(i.width) <= max_px).max_by_key(|i| i.width);
    fitting.or_else(|| infos.iter().min_by_key(|i| i.width))
}

/// The sheets of `item` to use on a screen `screen_px` device pixels wide, if it has any.
pub fn for_item(item: &BaseItemDto, screen_px: f64) -> Option<Trickplay> {
    let manifest: &HashMap<String, HashMap<String, TrickplayInfoDto>> = item.trickplay.as_ref()?;
    // The item's own media source first; any other otherwise.
    let (source, widths) = manifest
        .get_key_value(&item.id)
        .or_else(|| manifest.iter().min_by(|a, b| a.0.cmp(b.0)))?;
    let infos: Vec<TrickplayInfoDto> = widths.values().cloned().collect();
    let info = pick_width(&infos, screen_px * 0.2)?.clone();
    (info.thumbnail_count > 0 && info.interval > 0 && info.tile_width > 0 && info.tile_height > 0).then(|| {
        Trickplay { item_id: item.id.clone(), media_source_id: source.clone(), info }
    })
}

/// Where the frame of a position is: sheet `sheet`, column `col` and row `row` in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    pub sheet: u32,
    pub col: u32,
    pub row: u32,
}

/// The tile of the frame at `secs`: one frame per interval, the last one for later positions.
pub fn tile_at(info: &TrickplayInfoDto, secs: f64) -> Tile {
    let frame = ((secs.max(0.0) * 1000.0) / f64::from(info.interval.max(1))).floor() as u64;
    let frame = frame.min(u64::from(info.thumbnail_count.max(1) - 1)) as u32;
    let per_sheet = (info.tile_width * info.tile_height).max(1);
    let in_sheet = frame % per_sheet;
    Tile { sheet: frame / per_sheet, col: in_sheet % info.tile_width.max(1), row: in_sheet / info.tile_width.max(1) }
}

/// A version of the sheets, as the server makes it, so sheets made again with other settings get
/// other URLs (and the server lets the browser cache them for long).
pub fn sheet_version(info: &TrickplayInfoDto) -> String {
    format!(
        "{}-{}x{}-{}-{}",
        info.interval, info.tile_width, info.tile_height, info.thumbnail_count, info.bandwidth
    )
}

/// The URL of a sheet, with the images token (never the session token) for the CSS background.
pub fn sheet_url(tp: &Trickplay, sheet: u32, image_token: Option<&str>) -> String {
    let token = image_token.map(|t| format!("&stream_token={t}")).unwrap_or_default();
    format!(
        "/Videos/{}/Trickplay/{}/{sheet}.jpg?MediaSourceId={}&v={}{token}",
        tp.item_id,
        tp.info.width,
        tp.media_source_id,
        sheet_version(&tp.info)
    )
}

/// How wide the bubble shows a frame on a viewport `viewport_px` CSS pixels wide: its own width,
/// but no more than 45 % of the viewport.
pub fn display_width(info: &TrickplayInfoDto, viewport_px: f64) -> f64 {
    f64::from(info.width).min((viewport_px * 0.45).max(80.0))
}

/// The inline style of the frame in the bubble: the sheet as a background, scaled to
/// `display_w`, shifted to the tile.
pub fn frame_style(tp: &Trickplay, tile: Tile, display_w: f64, image_token: Option<&str>) -> String {
    let info = &tp.info;
    let scale = display_w / f64::from(info.width.max(1));
    let (w, h) = (f64::from(info.width) * scale, f64::from(info.height) * scale);
    format!(
        "width:{w:.1}px;height:{h:.1}px;background-image:url('{}');background-size:{:.1}px {:.1}px;background-position:-{:.1}px -{:.1}px;",
        sheet_url(tp, tile.sheet, image_token),
        w * f64::from(info.tile_width),
        h * f64::from(info.tile_height),
        w * f64::from(tile.col),
        h * f64::from(tile.row),
    )
}

/// The sheets to load ahead while playing at `secs`: its own and the next one.
pub fn preload_sheets(info: &TrickplayInfoDto, secs: f64) -> Vec<u32> {
    let current = tile_at(info, secs).sheet;
    let per_sheet = (info.tile_width * info.tile_height).max(1);
    let sheets = info.thumbnail_count.div_ceil(per_sheet);
    (current..sheets.min(current + 2)).collect()
}

/// Half the width of the scrubber's thumb: Blink and WebKit move its centre from this far into
/// the track to this far before its end (see `.jf-range` in styles.css).
const THUMB_INSET: f64 = 7.0;

/// The position (0–1) a pointer `offset_x` px into a scrubber `input_w` px wide points at.
pub fn frac_at(offset_x: f64, input_w: f64) -> f64 {
    let track = input_w - 2.0 * THUMB_INSET;
    if track <= 0.0 {
        return 0.0;
    }
    ((offset_x - THUMB_INSET) / track).clamp(0.0, 1.0)
}

/// The bubble's centre, in pixels from the left of the scrubber row: over position `frac` (0–1)
/// of a scrubber `input_w` wide starting `input_left` into the row, kept `bubble_w / 2` from the
/// row's edges.
pub fn bubble_center(input_left: f64, input_w: f64, frac: f64, bubble_w: f64, row_w: f64) -> f64 {
    let track = (input_w - 2.0 * THUMB_INSET).max(0.0);
    let x = input_left + THUMB_INSET + frac.clamp(0.0, 1.0) * track;
    let half = bubble_w / 2.0;
    if row_w <= bubble_w { row_w / 2.0 } else { x.clamp(half, row_w - half) }
}

/// Where the scrubber is in its row: the row's width, the scrubber's left edge and width, in
/// pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowLayout {
    pub row_w: f64,
    pub input_left: f64,
    pub input_w: f64,
}

/// Measures the scrubber row `row` as it is drawn now.
pub fn measure(row: &NodeRef) -> Option<RowLayout> {
    let row = row.cast::<HtmlElement>()?;
    let input: HtmlElement = row.query_selector(".jf-scrubber").ok()??.dyn_into().ok()?;
    Some(RowLayout {
        row_w: f64::from(row.client_width()),
        input_left: f64::from(input.offset_left()),
        input_w: f64::from(input.offset_width()),
    })
}

/// The width of the browser window in device pixels.
pub fn screen_device_px() -> f64 {
    web_sys::window()
        .map(|w| {
            let css = w.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1280.0);
            css * w.device_pixel_ratio().max(1.0)
        })
        .unwrap_or(1280.0)
}

fn viewport_css_px() -> f64 {
    web_sys::window()
        .and_then(|w| w.inner_width().ok())
        .and_then(|v| v.as_f64())
        .unwrap_or(1280.0)
}

/// The bubble over the scrubber at position `frac` (0–1) of the video, `secs` into it: the frame
/// there and `label`, the time.
pub fn bubble(tp: &Trickplay, secs: f64, frac: f64, label: String, layout: Option<RowLayout>, image_token: Option<&str>) -> Html {
    let display_w = display_width(&tp.info, viewport_css_px());
    let style = frame_style(tp, tile_at(&tp.info, secs), display_w, image_token);
    // The bubble's padding on both sides.
    let bubble_w = display_w + 8.0;
    let left = layout.map_or(0.0, |l| bubble_center(l.input_left, l.input_w, frac, bubble_w, l.row_w));
    html! {
        <div class="jf-trickplay-bubble" style={format!("left:{left:.1}px;")} aria-hidden="true">
            <div class="jf-trickplay-frame" style={style}></div>
            <div class="jf-trickplay-time">{label}</div>
        </div>
    }
}

/// Hidden images that load the sheets of `secs` and after ahead of a seek.
pub fn preload(tp: &Trickplay, secs: f64, image_token: Option<&str>) -> Html {
    html! {
        <div class="jf-trickplay-preload" aria-hidden="true">
            {
                for preload_sheets(&tp.info, secs).into_iter().map(|sheet| html! {
                    <img src={sheet_url(tp, sheet, image_token)} alt="" />
                })
            }
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(width: u32, count: u32) -> TrickplayInfoDto {
        TrickplayInfoDto {
            width,
            height: width * 9 / 16,
            tile_width: 10,
            tile_height: 10,
            thumbnail_count: count,
            interval: 10_000,
            bandwidth: 1,
        }
    }

    #[test]
    fn picks_the_widest_that_fits_or_the_narrowest() {
        let infos = [info(480, 1), info(320, 1), info(640, 1)];
        assert_eq!(pick_width(&infos, 500.0).unwrap().width, 480);
        assert_eq!(pick_width(&infos, 1000.0).unwrap().width, 640);
        assert_eq!(pick_width(&infos, 100.0).unwrap().width, 320);
        assert_eq!(pick_width(&[], 100.0), None);
    }

    #[test]
    fn positions_map_to_sheets_and_tiles() {
        let i = info(320, 132);
        assert_eq!(tile_at(&i, 0.0), Tile { sheet: 0, col: 0, row: 0 });
        assert_eq!(tile_at(&i, 9.99), Tile { sheet: 0, col: 0, row: 0 });
        assert_eq!(tile_at(&i, 10.0), Tile { sheet: 0, col: 1, row: 0 });
        assert_eq!(tile_at(&i, 125.0), Tile { sheet: 0, col: 2, row: 1 });
        assert_eq!(tile_at(&i, 1000.0), Tile { sheet: 1, col: 0, row: 0 });
        // Past the last frame: the last frame.
        assert_eq!(tile_at(&i, 5000.0), Tile { sheet: 1, col: 1, row: 3 });
        assert_eq!(tile_at(&i, -3.0), Tile { sheet: 0, col: 0, row: 0 });
    }

    #[test]
    fn the_frame_style_shifts_and_scales_the_sheet() {
        let tp = Trickplay { item_id: "it".into(), media_source_id: "it".into(), info: info(320, 132) };
        let tile = Tile { sheet: 1, col: 2, row: 3 };
        assert_eq!(
            frame_style(&tp, tile, 160.0, Some("st1.tok")),
            "width:160.0px;height:90.0px;background-image:url('/Videos/it/Trickplay/320/1.jpg?MediaSourceId=it&v=10000-10x10-132-1&stream_token=st1.tok');background-size:1600.0px 900.0px;background-position:-320.0px -270.0px;"
        );
        assert_eq!(sheet_url(&tp, 0, None), "/Videos/it/Trickplay/320/0.jpg?MediaSourceId=it&v=10000-10x10-132-1");
    }

    #[test]
    fn frames_shrink_on_narrow_screens() {
        assert_eq!(display_width(&info(320, 1), 1280.0), 320.0);
        assert_eq!(display_width(&info(320, 1), 375.0), 168.75);
    }

    #[test]
    fn the_current_and_next_sheet_are_loaded_ahead() {
        let i = info(320, 132);
        assert_eq!(preload_sheets(&i, 0.0), [0, 1]);
        assert_eq!(preload_sheets(&i, 1100.0), [1]);
    }

    #[test]
    fn the_bubble_stays_over_the_thumb_and_inside_the_row() {
        // The thumb's centre runs from 7 px to 7 px before the end.
        assert_eq!(bubble_center(50.0, 514.0, 0.5, 100.0, 700.0), 307.0);
        assert_eq!(bubble_center(100.0, 514.0, 0.0, 100.0, 700.0), 107.0);
        assert_eq!(bubble_center(50.0, 514.0, 0.0, 200.0, 700.0), 100.0);
        assert_eq!(bubble_center(50.0, 514.0, 1.0, 200.0, 600.0), 500.0);
        assert_eq!(bubble_center(0.0, 100.0, 0.5, 200.0, 150.0), 75.0);
    }

    #[test]
    fn pointer_positions_map_like_the_range_input() {
        assert_eq!(frac_at(7.0, 514.0), 0.0);
        assert_eq!(frac_at(257.0, 514.0), 0.5);
        assert_eq!(frac_at(600.0, 514.0), 1.0);
        assert_eq!(frac_at(3.0, 10.0), 0.0);
    }

    #[test]
    fn items_without_sheets_have_no_preview() {
        let mut item: BaseItemDto = serde_json::from_value(serde_json::json!({ "Id": "it", "Name": "Ep" })).unwrap();
        assert_eq!(for_item(&item, 2000.0), None);
        item.trickplay = Some(HashMap::from([("it".to_string(), HashMap::new())]));
        assert_eq!(for_item(&item, 2000.0), None);
        item.trickplay = Some(HashMap::from([(
            "it".to_string(),
            HashMap::from([("320".to_string(), info(320, 132)), ("160".to_string(), info(160, 132))]),
        )]));
        assert_eq!(for_item(&item, 2000.0).unwrap().info.width, 320);
        assert_eq!(for_item(&item, 1000.0).unwrap().info.width, 160);
    }
}
