//! The dashboard's trickplay settings: Playback → Trickplay edits the server's
//! `TrickplayOptions`, and the library editor's "Trickplay" switches edit the library's options.
//! Both are the server's typed settings, not the dashboard's own `AdminConfig` blob.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;
use yew::prelude::*;

use crate::api;
use crate::dashboard::{admin_check, admin_num_field, admin_select, admin_text_field};
use crate::models::SessionAuth;

/// The server's `TrickplayOptions`, as `/System/Configuration` returns them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct TrickplayOptions {
    pub enable_hw_acceleration: bool,
    pub enable_hw_encoding: bool,
    pub enable_key_frame_only_extraction: bool,
    pub scan_behavior: String,
    pub process_priority: String,
    pub interval: u32,
    pub width_resolutions: Vec<u32>,
    pub tile_width: u32,
    pub tile_height: u32,
    pub qscale: u32,
    pub jpeg_quality: u32,
    pub process_threads: u32,
}

impl Default for TrickplayOptions {
    fn default() -> Self {
        Self {
            enable_hw_acceleration: false,
            enable_hw_encoding: false,
            enable_key_frame_only_extraction: false,
            scan_behavior: "NonBlocking".into(),
            process_priority: "BelowNormal".into(),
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

/// The widths in `text` ("320, 480"), or why it is not a list of widths.
pub fn parse_widths(text: &str) -> Result<Vec<u32>, String> {
    let widths = text
        .split(',')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| w.parse::<u32>().map_err(|_| format!("\"{w}\" is not a width")))
        .collect::<Result<Vec<u32>, String>>()?;
    if widths.is_empty() {
        return Err("Enter at least one width".into());
    }
    Ok(widths)
}

/// `widths` as the text field shows them.
pub fn widths_text(widths: &[u32]) -> String {
    widths.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

/// The body of `POST /System/Configuration` that saves only the trickplay options.
pub fn save_payload(options: &TrickplayOptions) -> Value {
    json!({ "TrickplayOptions": options })
}

#[derive(Properties, PartialEq)]
pub struct TrickplayPageProps {
    pub auth: SessionAuth,
    pub on_toast: Callback<String>,
}

/// Playback → Trickplay.
#[function_component(TrickplayPage)]
pub fn trickplay_page(props: &TrickplayPageProps) -> Html {
    let options = use_state(|| Option::<TrickplayOptions>::None);
    let widths = use_state(String::new);
    {
        let auth = props.auth.clone();
        let options = options.clone();
        let widths = widths.clone();
        let on_toast = props.on_toast.clone();
        use_effect_with((), move |_| {
            spawn_local(async move {
                match api::get_json::<Value>("/System/Configuration", Some(&auth.token)).await {
                    Ok(cfg) => {
                        let loaded: TrickplayOptions = cfg
                            .get("TrickplayOptions")
                            .and_then(|v| serde_json::from_value(v.clone()).ok())
                            .unwrap_or_default();
                        widths.set(widths_text(&loaded.width_resolutions));
                        options.set(Some(loaded));
                    }
                    Err(e) => on_toast.emit(format!("Could not load the trickplay settings: {e}")),
                }
            });
            || ()
        });
    }
    let Some(current) = (*options).clone() else {
        return html! { <div class="jf-admin-form-wrap"><div class="jf-field-help">{"Loading…"}</div></div> };
    };

    let update = |f: fn(&mut TrickplayOptions, bool)| {
        let options = options.clone();
        Callback::from(move |v: bool| {
            if let Some(mut next) = (*options).clone() {
                f(&mut next, v);
                options.set(Some(next));
            }
        })
    };
    let update_num = |f: fn(&mut TrickplayOptions, u32)| {
        let options = options.clone();
        Callback::from(move |v: u32| {
            if let Some(mut next) = (*options).clone() {
                f(&mut next, v);
                options.set(Some(next));
            }
        })
    };
    let update_str = |f: fn(&mut TrickplayOptions, String)| {
        let options = options.clone();
        Callback::from(move |v: String| {
            if let Some(mut next) = (*options).clone() {
                f(&mut next, v);
                options.set(Some(next));
            }
        })
    };
    let on_widths = {
        let widths = widths.clone();
        Callback::from(move |v: String| widths.set(v))
    };
    let on_submit = {
        let auth = props.auth.clone();
        let options = options.clone();
        let widths = widths.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let Some(mut next) = (*options).clone() else { return };
            match parse_widths(&widths) {
                Ok(w) => next.width_resolutions = w,
                Err(msg) => {
                    on_toast.emit(msg);
                    return;
                }
            }
            let auth = auth.clone();
            let on_toast = on_toast.clone();
            let body = save_payload(&next);
            spawn_local(async move {
                match api::post_empty("/System/Configuration", Some(&auth.token), Some(&body)).await {
                    Ok(()) => on_toast.emit("Trickplay settings saved".to_string()),
                    Err(e) => on_toast.emit(format!("Save failed: {e}")),
                }
            });
        })
    };

    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={on_submit}>
                <h2 class="jf-settings-section-title">{"Trickplay"}</h2>
                {admin_check("Only generate images from key frames", current.enable_key_frame_only_extraction, Some("Extract key frames only for significantly faster processing with less accurate timing."), update(|o, v| o.enable_key_frame_only_extraction = v))}
                {admin_select(
                    "Scan Behavior",
                    &current.scan_behavior,
                    &[
                        ("NonBlocking", "Non Blocking - queues generation, then returns"),
                        ("Blocking", "Blocking - waits for generation before completing scan"),
                    ],
                    Some("The default behavior is non blocking, which will add media to the library before trickplay generation is done."),
                    update_str(|o, v| o.scan_behavior = v),
                )}
                {admin_select(
                    "Process Priority",
                    &current.process_priority,
                    &[("Idle", "Idle"), ("BelowNormal", "Below Normal"), ("Normal", "Normal"), ("AboveNormal", "Above Normal"), ("High", "High")],
                    Some("Setting this lower or higher will determine how the CPU prioritizes trickplay generation. Above normal needs the server to have the right to raise priorities."),
                    update_str(|o, v| o.process_priority = v),
                )}
                {admin_num_field("Image Interval", current.interval, Some("Interval of time (ms) between each new trickplay image. At least 1000."), update_num(|o, v| o.interval = v))}
                {admin_text_field("Width Resolutions", &widths, Some("Comma separated list of the widths (px) that trickplay images will be generated at. Even numbers from 32 to 1920."), on_widths)}
                {admin_num_field("Tile Width", current.tile_width, Some("Maximum number of images per tile in the X direction (1–20)."), update_num(|o, v| o.tile_width = v))}
                {admin_num_field("Tile Height", current.tile_height, Some("Maximum number of images per tile in the Y direction (1–20)."), update_num(|o, v| o.tile_height = v))}
                {admin_num_field("JPEG Quality", current.jpeg_quality, Some("The JPEG compression quality for trickplay images (1–100)."), update_num(|o, v| o.jpeg_quality = v))}
                {admin_num_field("Decoding Threads", current.process_threads, Some("The number of threads used for trickplay generation. 0 lets the decoder choose."), update_num(|o, v| o.process_threads = v))}
                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
            </form>
        </div>
    }
}

/// A library's trickplay switches, as `/Library/VirtualFolders` returns them in
/// `LibraryOptions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct LibrarySwitches {
    pub enable_trickplay_image_extraction: bool,
    pub extract_trickplay_images_during_library_scan: bool,
    pub save_trickplay_with_media: bool,
}

/// The body of `POST /Library/VirtualFolders/LibraryOptions` that saves only the switches; the
/// server keeps the library's other options.
pub fn library_payload(library_id: &str, switches: &LibrarySwitches) -> Value {
    json!({ "Id": library_id, "LibraryOptions": switches })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FolderSwitches {
    #[serde(default)]
    item_id: String,
    #[serde(default)]
    library_options: Option<LibrarySwitches>,
}

#[derive(Properties, PartialEq)]
pub struct LibraryTrickplayProps {
    pub auth: SessionAuth,
    pub library_id: String,
    pub on_toast: Callback<String>,
}

/// The library editor's "Trickplay" switches. Changes are saved at once.
#[function_component(LibraryTrickplay)]
pub fn library_trickplay(props: &LibraryTrickplayProps) -> Html {
    let switches = use_state(|| Option::<LibrarySwitches>::None);
    {
        let auth = props.auth.clone();
        let library_id = props.library_id.clone();
        let switches = switches.clone();
        let on_toast = props.on_toast.clone();
        use_effect_with(props.library_id.clone(), move |_| {
            spawn_local(async move {
                match api::get_json::<Vec<FolderSwitches>>("/Library/VirtualFolders", Some(&auth.token)).await {
                    Ok(folders) => {
                        let found = folders.into_iter().find(|f| f.item_id == library_id);
                        switches.set(Some(found.and_then(|f| f.library_options).unwrap_or_default()));
                    }
                    Err(e) => on_toast.emit(format!("Could not load the trickplay switches: {e}")),
                }
            });
            || ()
        });
    }
    let Some(current) = *switches else {
        return html! { <div class="jf-field-help">{"Loading…"}</div> };
    };
    let toggle = |f: fn(&mut LibrarySwitches, bool)| {
        let auth = props.auth.clone();
        let library_id = props.library_id.clone();
        let switches = switches.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |v: bool| {
            let mut next = current;
            f(&mut next, v);
            switches.set(Some(next));
            let auth = auth.clone();
            let body = library_payload(&library_id, &next);
            let switches = switches.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                let url = "/Library/VirtualFolders/LibraryOptions";
                if let Err(e) = api::post_empty(url, Some(&auth.token), Some(&body)).await {
                    on_toast.emit(format!("Saving the trickplay switches failed: {e}"));
                    switches.set(Some(current));
                }
            });
        })
    };
    html! {
        <>
            {admin_check("Enable trickplay image extraction", current.enable_trickplay_image_extraction, Some("Trickplay images are similar to chapter images, except they span the entire length of the content and are used to show a preview when scrubbing through videos. The \"Generate Trickplay Images\" task makes them."), toggle(|s, v| s.enable_trickplay_image_extraction = v))}
            {admin_check("Extract trickplay images during the library scan", current.extract_trickplay_images_during_library_scan, Some("Also make them for new and changed videos right after a library scan."), toggle(|s, v| s.extract_trickplay_images_during_library_scan = v))}
            {admin_check("Save trickplay images next to media", current.save_trickplay_with_media, Some("Keep them in a \"<file name>.trickplay\" folder next to each video. The media folder must be writable."), toggle(|s, v| s.save_trickplay_with_media = v))}
        </>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_parse_from_and_print_as_text() {
        assert_eq!(parse_widths("320, 480 ,"), Ok(vec![320, 480]));
        assert!(parse_widths("320, wide").is_err());
        assert!(parse_widths(" , ").is_err());
        assert_eq!(widths_text(&[320, 480]), "320,480");
    }

    #[test]
    fn options_round_trip_the_server_json() {
        let server = json!({
            "EnableHwAcceleration": false, "EnableHwEncoding": true,
            "EnableKeyFrameOnlyExtraction": true, "ScanBehavior": "Blocking",
            "ProcessPriority": "Idle", "Interval": 5000, "WidthResolutions": [320, 480],
            "TileWidth": 8, "TileHeight": 9, "Qscale": 6, "JpegQuality": 80, "ProcessThreads": 2
        });
        let options: TrickplayOptions = serde_json::from_value(server.clone()).unwrap();
        assert_eq!(options.scan_behavior, "Blocking");
        // Values the page does not show are sent back as they came.
        assert_eq!(save_payload(&options), json!({ "TrickplayOptions": server }));
    }

    #[test]
    fn library_payload_sends_only_the_switches() {
        let body = library_payload(
            "lib1",
            &LibrarySwitches { enable_trickplay_image_extraction: true, ..Default::default() },
        );
        assert_eq!(
            body,
            json!({ "Id": "lib1", "LibraryOptions": {
                "EnableTrickplayImageExtraction": true,
                "ExtractTrickplayImagesDuringLibraryScan": false,
                "SaveTrickplayWithMedia": false
            }})
        );
    }
}
