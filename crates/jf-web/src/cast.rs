#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code, unused_imports))]

use js_sys::{Array, Function, Object, Promise, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlVideoElement;

/// Google's official Default Media Receiver App ID (supports MP4/fMP4, HLS, WebVTT, artwork).
const DEFAULT_MEDIA_RECEIVER_APP_ID: &str = "CC1AD845";

fn get_prop(target: &JsValue, key: &str) -> Option<JsValue> {
    if target.is_null() || target.is_undefined() {
        return None;
    }
    Reflect::get(target, &JsValue::from_str(key))
        .ok()
        .filter(|v| !v.is_null() && !v.is_undefined())
}

fn call_method(target: &JsValue, method: &str, args: &Array) -> Result<JsValue, String> {
    let func_val =
        get_prop(target, method).ok_or_else(|| format!("Cast method '{method}' unavailable"))?;
    let func: Function = func_val
        .dyn_into()
        .map_err(|_| format!("'{method}' is not callable"))?;
    func.apply(target, args)
        .map_err(|e| format!("Cast '{method}' failed: {e:?}"))
}

fn cast_context() -> Option<JsValue> {
    let win: JsValue = web_sys::window()?.into();
    let cast = get_prop(&win, "cast")?;
    let framework = get_prop(&cast, "framework")?;
    let ctx_cls = get_prop(&framework, "CastContext")?;
    call_method(&ctx_cls, "getInstance", &Array::new()).ok()
}

fn configure_cast_context() {
    let Some(ctx) = cast_context() else {
        return;
    };
    let opts = Object::new();
    let _ = Reflect::set(
        &opts,
        &JsValue::from_str("receiverApplicationId"),
        &JsValue::from_str(DEFAULT_MEDIA_RECEIVER_APP_ID),
    );
    let _ = Reflect::set(
        &opts,
        &JsValue::from_str("autoJoinPolicy"),
        &JsValue::from_str("origin_scoped"),
    );
    let args = Array::new();
    args.push(&opts);
    let _ = call_method(&ctx, "setOptions", &args);
}

const CAST_SDK_URL: &str =
    "https://www.gstatic.com/cv/js/sender/v1/cast_sender.js?loadCastFramework=1";

/// How long `ensure_cast_sdk` waits for the SDK before giving up.
#[cfg(target_arch = "wasm32")]
const CAST_SDK_TIMEOUT_MS: i32 = 10_000;

#[cfg(target_arch = "wasm32")]
thread_local! {
    /// Promise (resolving to a bool) of the in-flight or finished SDK load.
    static SDK_LOAD: std::cell::RefCell<Option<Promise>> = const { std::cell::RefCell::new(None) };
}

/// True for desktop Chromium browsers (Chrome, Edge, Opera, Brave, ...) on
/// Windows, macOS, Linux or ChromeOS: the only browsers with a Cast sender.
pub fn cast_button_visible_for_ua(ua: &str) -> bool {
    let chromium = ua.contains("Chrome/") || ua.contains("Chromium/");
    let mobile = ["Android", "iPhone", "iPad", "iPod", "CriOS", "EdgiOS", "FxiOS", "Mobile"]
        .iter()
        .any(|m| ua.contains(m));
    let firefox = ua.contains("Firefox/");
    chromium && !mobile && !firefox
}

/// Whether the cast button should be shown in this browser.
pub fn cast_button_visible() -> bool {
    web_sys::window()
        .and_then(|w| w.navigator().user_agent().ok())
        .is_some_and(|ua| cast_button_visible_for_ua(&ua))
}

#[cfg(target_arch = "wasm32")]
fn start_sdk_load() -> Promise {
    Promise::new(&mut |resolve, _reject| {
        let Some(win) = web_sys::window() else {
            let _ = resolve.call1(&JsValue::NULL, &JsValue::FALSE);
            return;
        };
        let on_available = {
            let resolve = resolve.clone();
            Closure::<dyn FnMut(bool)>::new(move |available: bool| {
                if available {
                    configure_cast_context();
                }
                let _ = resolve.call1(&JsValue::NULL, &JsValue::from_bool(available));
            })
        };
        let _ = Reflect::set(
            &win,
            &JsValue::from_str("__onGCastApiAvailable"),
            on_available.as_ref().unchecked_ref(),
        );
        on_available.forget();

        let on_error = {
            let resolve = resolve.clone();
            Closure::<dyn FnMut()>::new(move || {
                let _ = resolve.call1(&JsValue::NULL, &JsValue::FALSE);
            })
        };
        let on_timeout = Closure::<dyn FnMut()>::new(move || {
            let _ = resolve.call1(&JsValue::NULL, &JsValue::FALSE);
        });
        let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(
            on_timeout.as_ref().unchecked_ref(),
            CAST_SDK_TIMEOUT_MS,
        );
        on_timeout.forget();

        let doc = gloo_utils::document();
        if let Ok(script) = doc.create_element("script") {
            let _ = script.set_attribute("src", CAST_SDK_URL);
            let _ = script.set_attribute("async", "");
            let _ = script.set_attribute("data-cast-sdk", "");
            let _ = script
                .add_event_listener_with_callback("error", on_error.as_ref().unchecked_ref());
            if let Some(root) = doc.document_element() {
                let _ = root.append_child(&script);
            }
        }
        on_error.forget();
    })
}

/// Loads the Google Cast Web Sender SDK on demand and resolves `true` once it
/// is initialised (`CastContext` configured with the Default Media Receiver).
///
/// The script tag is injected once; concurrent and later calls share the same
/// load and resolve immediately when the SDK is already available. Resolves
/// `false` on a load error or after 10 seconds, and removes the failed script
/// so that a later call can retry. Nothing is loaded until this is called.
pub async fn ensure_cast_sdk() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        if cast_context().is_some() {
            configure_cast_context();
            return true;
        }
        let promise = SDK_LOAD.with(|slot| {
            slot.borrow_mut()
                .get_or_insert_with(start_sdk_load)
                .clone()
        });
        let ok = JsFuture::from(promise)
            .await
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !ok {
            SDK_LOAD.with(|slot| slot.borrow_mut().take());
            if let Ok(Some(script)) = gloo_utils::document().query_selector("script[data-cast-sdk]")
            {
                script.remove();
            }
        }
        ok
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Why `request_cast_session_on_demand` did not connect.
#[derive(Debug, PartialEq)]
pub enum CastSessionError {
    /// The click that loaded the SDK no longer has a user activation, so the
    /// browser would refuse the dialog: the user should click again.
    ClickAgain,
    /// The Cast SDK could not be loaded or initialised.
    Unavailable,
    /// The user dismissed the dialog.
    Cancelled,
    /// No Cast receivers were found.
    NoDevices,
    /// Any other Cast error code.
    Failed(String),
}

/// Reduces what `requestSession()` produced (the error code from a resolved
/// string or a rejection; `None` for a resolved null/undefined) to an outcome.
pub fn classify_session_result(code: Option<&str>) -> Result<(), CastSessionError> {
    match code {
        None => Ok(()),
        Some("cancel") => Err(CastSessionError::Cancelled),
        Some("receiver_unavailable") => Err(CastSessionError::NoDevices),
        Some(other) => Err(CastSessionError::Failed(other.to_string())),
    }
}

/// Toast text for a failed session request; `None` when nothing should be shown.
pub fn session_error_message(err: &CastSessionError) -> Option<String> {
    match err {
        CastSessionError::ClickAgain => Some("Click cast again".to_string()),
        CastSessionError::NoDevices => Some("No cast devices found".to_string()),
        CastSessionError::Failed(code) => Some(format!("Cast failed ({code})")),
        CastSessionError::Unavailable => Some("Cast SDK unavailable".to_string()),
        CastSessionError::Cancelled => None,
    }
}

/// `navigator.userActivation.isActive`; treated as active when unsupported.
#[cfg(target_arch = "wasm32")]
fn user_activation_active() -> bool {
    let Some(win) = web_sys::window() else {
        return true;
    };
    let nav: JsValue = win.navigator().into();
    get_prop(&nav, "userActivation")
        .and_then(|ua| get_prop(&ua, "isActive"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// Loads the SDK if needed, then opens the Cast session dialog.
pub async fn request_cast_session_on_demand() -> Result<String, CastSessionError> {
    #[cfg(target_arch = "wasm32")]
    {
        let was_loaded = is_cast_sdk_available();
        if !ensure_cast_sdk().await {
            return Err(CastSessionError::Unavailable);
        }
        if !was_loaded && !user_activation_active() {
            return Err(CastSessionError::ClickAgain);
        }
        request_cast_session().await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err(CastSessionError::Unavailable)
    }
}

/// Returns `true` when the Google Cast Web Sender SDK is loaded and ready.
pub fn is_cast_sdk_available() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        cast_context().is_some()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Returns the friendly name of the currently connected Chromecast device, if any.
pub fn connected_device_name() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        let ctx = cast_context()?;
        let session = call_method(&ctx, "getCurrentSession", &Array::new()).ok()?;
        if session.is_null() || session.is_undefined() {
            return None;
        }
        let device = call_method(&session, "getCastDevice", &Array::new()).ok()?;
        get_prop(&device, "friendlyName").and_then(|v| v.as_string())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

/// Opens the browser's Chromecast device picker via CastContext and returns the
/// connected device name on success.
pub async fn request_cast_session() -> Result<String, CastSessionError> {
    #[cfg(target_arch = "wasm32")]
    {
        configure_cast_context();
        let ctx = cast_context().ok_or(CastSessionError::Unavailable)?;
        let prom_val = call_method(&ctx, "requestSession", &Array::new())
            .map_err(|_| CastSessionError::Unavailable)?;
        let promise: Promise = prom_val
            .dyn_into()
            .map_err(|_| CastSessionError::Failed("no_promise".to_string()))?;
        // The SDK may resolve with an error-code string or reject; handle both.
        let code = match JsFuture::from(promise).await {
            Ok(v) if v.is_null() || v.is_undefined() => None,
            Ok(v) => Some(error_code(&v)),
            Err(e) => Some(error_code(&e)),
        };
        classify_session_result(code.as_deref())?;
        Ok(connected_device_name().unwrap_or_else(|| "Chromecast".to_string()))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err(CastSessionError::Unavailable)
    }
}

/// Extracts a string error code from a string or an object with `code`/`message`.
#[cfg(target_arch = "wasm32")]
fn error_code(v: &JsValue) -> String {
    v.as_string()
        .or_else(|| get_prop(v, "code").and_then(|c| c.as_string()))
        .or_else(|| get_prop(v, "message").and_then(|c| c.as_string()))
        .unwrap_or_else(|| "unknown".to_string())
}

/// Disconnects the active Chromecast session (if any).
pub fn stop_cast_session() {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(ctx) = cast_context()
            && let Ok(session) = call_method(&ctx, "getCurrentSession", &Array::new())
            && !session.is_null()
            && !session.is_undefined()
        {
            let args = Array::new();
            args.push(&JsValue::from_bool(true));
            let _ = call_method(&session, "endSession", &args);
        }
    }
}

/// Loads media (stream URL, title, poster, optional WebVTT subtitle, start time)
/// onto the active Chromecast session.
#[allow(clippy::too_many_arguments)]
pub async fn load_media_on_cast(
    stream_url: &str,
    content_type: &str,
    title: &str,
    subtitle: Option<&str>,
    poster_url: Option<&str>,
    vtt_url: Option<&str>,
    start_secs: f64,
) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        let win: JsValue = web_sys::window()
            .ok_or_else(|| "window unavailable".to_string())?
            .into();
        let chrome = get_prop(&win, "chrome").ok_or("chrome namespace unavailable")?;
        let chrome_cast = get_prop(&chrome, "cast").ok_or("chrome.cast unavailable")?;
        let media_ns = get_prop(&chrome_cast, "media").ok_or("chrome.cast.media unavailable")?;

        let ctx = cast_context().ok_or("CastContext unavailable")?;
        let session = call_method(&ctx, "getCurrentSession", &Array::new())?;
        if session.is_null() || session.is_undefined() {
            return Err("No active Cast session".into());
        }

        // new chrome.cast.media.MediaInfo(stream_url, content_type)
        let media_info_ctor: Function = get_prop(&media_ns, "MediaInfo")
            .ok_or("MediaInfo constructor missing")?
            .dyn_into()
            .map_err(|_| "MediaInfo not constructible")?;
        let mi_args = Array::new();
        mi_args.push(&JsValue::from_str(stream_url));
        mi_args.push(&JsValue::from_str(content_type));
        let media_info = Reflect::construct(&media_info_ctor, &mi_args)
            .map_err(|e| format!("construct MediaInfo: {e:?}"))?;

        // Attach metadata (title, subtitle, poster)
        if let Some(meta_ctor_val) = get_prop(&media_ns, "GenericMediaMetadata")
            && let Ok(meta_ctor) = meta_ctor_val.dyn_into::<Function>()
            && let Ok(meta) = Reflect::construct(&meta_ctor, &Array::new())
        {
            let _ = Reflect::set(&meta, &JsValue::from_str("title"), &JsValue::from_str(title));
            if let Some(sub) = subtitle {
                let _ = Reflect::set(
                    &meta,
                    &JsValue::from_str("subtitle"),
                    &JsValue::from_str(sub),
                );
            }
            if let Some(poster) = poster_url
                && let Some(img_ctor_val) = get_prop(&chrome_cast, "Image")
                && let Ok(img_ctor) = img_ctor_val.dyn_into::<Function>()
            {
                let img_args = Array::new();
                img_args.push(&JsValue::from_str(poster));
                if let Ok(img_obj) = Reflect::construct(&img_ctor, &img_args) {
                    let imgs = Array::new();
                    imgs.push(&img_obj);
                    let _ = Reflect::set(&meta, &JsValue::from_str("images"), &imgs);
                }
            }
            let _ = Reflect::set(&media_info, &JsValue::from_str("metadata"), &meta);
        }

        // Attach optional WebVTT subtitle track
        let mut has_vtt = false;
        if let Some(vtt) = vtt_url
            && let Some(track_ctor_val) = get_prop(&media_ns, "Track")
            && let Ok(track_ctor) = track_ctor_val.dyn_into::<Function>()
        {
            let t_args = Array::new();
            t_args.push(&JsValue::from_f64(1.0));
            t_args.push(&JsValue::from_str("TEXT"));
            if let Ok(track) = Reflect::construct(&track_ctor, &t_args) {
                let _ = Reflect::set(
                    &track,
                    &JsValue::from_str("trackContentId"),
                    &JsValue::from_str(vtt),
                );
                let _ = Reflect::set(
                    &track,
                    &JsValue::from_str("trackContentType"),
                    &JsValue::from_str("text/vtt"),
                );
                let _ = Reflect::set(
                    &track,
                    &JsValue::from_str("subtype"),
                    &JsValue::from_str("SUBTITLES"),
                );
                let _ = Reflect::set(
                    &track,
                    &JsValue::from_str("name"),
                    &JsValue::from_str("Subtitles"),
                );
                let tracks = Array::new();
                tracks.push(&track);
                let _ = Reflect::set(&media_info, &JsValue::from_str("tracks"), &tracks);
                has_vtt = true;
            }
        }

        // new chrome.cast.media.LoadRequest(mediaInfo)
        let req_ctor: Function = get_prop(&media_ns, "LoadRequest")
            .ok_or("LoadRequest constructor missing")?
            .dyn_into()
            .map_err(|_| "LoadRequest not constructible")?;
        let req_args = Array::new();
        req_args.push(&media_info);
        let load_req = Reflect::construct(&req_ctor, &req_args)
            .map_err(|e| format!("construct LoadRequest: {e:?}"))?;
        let _ = Reflect::set(
            &load_req,
            &JsValue::from_str("autoplay"),
            &JsValue::from_bool(true),
        );
        if start_secs > 1.0 {
            let _ = Reflect::set(
                &load_req,
                &JsValue::from_str("currentTime"),
                &JsValue::from_f64(start_secs),
            );
        }
        if has_vtt {
            let active_ids = Array::new();
            active_ids.push(&JsValue::from_f64(1.0));
            let _ = Reflect::set(
                &load_req,
                &JsValue::from_str("activeTrackIds"),
                &active_ids,
            );
        }

        let load_args = Array::new();
        load_args.push(&load_req);
        let prom_val = call_method(&session, "loadMedia", &load_args)?;
        let promise: Promise = prom_val
            .dyn_into()
            .map_err(|_| "loadMedia did not return a Promise".to_string())?;
        JsFuture::from(promise)
            .await
            .map_err(|e| format!("Cast loadMedia failed: {e:?}"))?;
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (
            stream_url,
            content_type,
            title,
            subtitle,
            poster_url,
            vtt_url,
            start_secs,
        );
        Err("Cast unavailable outside wasm32".into())
    }
}

/// W3C Remote Playback API fallback (`video.remote.prompt()`) for Chrome/Edge
/// on plain HTTP LAN origins where Google Cast Sender SDK may not initialize.
pub async fn prompt_remote_playback(video: &HtmlVideoElement) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        let video_js: JsValue = video.clone().into();
        let remote = get_prop(&video_js, "remote")
            .ok_or_else(|| "Remote Playback API not supported in this browser".to_string())?;
        let prom_val = call_method(&remote, "prompt", &Array::new())?;
        let promise: Promise = prom_val
            .dyn_into()
            .map_err(|_| "remote.prompt() did not return a Promise".to_string())?;
        JsFuture::from(promise)
            .await
            .map_err(|e| format!("Remote playback cancelled or unavailable: {e:?}"))?;
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = video;
        Err("Remote Playback unavailable outside wasm32".into())
    }
}

/// Converts the user's `chromecast_quality` setting (from Settings → Playback)
/// into `(max_height, video_bitrate)` caps for Cast transcode URLs.
pub fn chromecast_quality_params(pref: &str) -> Option<(Option<u32>, u32)> {
    match pref {
        "120 Mbps" => Some((None, 40_000_000)),
        "80 Mbps" => Some((None, 40_000_000)),
        "40 Mbps" => Some((None, 40_000_000)),
        "20 Mbps" => Some((Some(2160), 20_000_000)),
        "8 Mbps" => Some((Some(1080), 8_000_000)),
        "4 Mbps" => Some((Some(720), 4_000_000)),
        "1.5 Mbps" => Some((Some(480), 1_500_000)),
        _ => None,
    }
}

/// Builds an absolute URL (`http(s)://host:port/...`) for Chromecast receivers.
pub fn to_absolute_url(path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window()
            && let Ok(origin) = win.location().origin()
        {
            return format!("{origin}{path}");
        }
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_result_classification() {
        assert_eq!(classify_session_result(None), Ok(()));
        assert_eq!(classify_session_result(Some("cancel")), Err(CastSessionError::Cancelled));
        assert_eq!(
            classify_session_result(Some("receiver_unavailable")),
            Err(CastSessionError::NoDevices)
        );
        assert_eq!(
            classify_session_result(Some("session_error")),
            Err(CastSessionError::Failed("session_error".to_string()))
        );
        assert_eq!(session_error_message(&CastSessionError::Cancelled), None);
        assert_eq!(
            session_error_message(&CastSessionError::NoDevices).as_deref(),
            Some("No cast devices found")
        );
        assert_eq!(
            session_error_message(&CastSessionError::Failed("x".into())).as_deref(),
            Some("Cast failed (x)")
        );
    }

    #[test]
    fn cast_button_visible_only_on_desktop_chromium() {
        let cases = [
            ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36", true),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 Edg/126.0.0.0", true),
            ("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36", true),
            ("Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36", true),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 OPR/112.0.0.0", true),
            ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 Brave/126", true),
            ("Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36", false),
            ("Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/126.0.0.0 Mobile/15E148 Safari/604.1", false),
            ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:127.0) Gecko/20100101 Firefox/127.0", false),
            ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15", false),
            ("Mozilla/5.0 (iPad; CPU OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1", false),
            ("", false),
        ];
        for (ua, expected) in cases {
            assert_eq!(cast_button_visible_for_ua(ua), expected, "{ua}");
        }
    }

    #[test]
    fn chromecast_quality_mapping_and_url_helpers() {
        assert_eq!(chromecast_quality_params("Auto"), None);
        assert_eq!(chromecast_quality_params("8 Mbps"), Some((Some(1080), 8_000_000)));
        assert_eq!(chromecast_quality_params("4 Mbps"), Some((Some(720), 4_000_000)));
        assert_eq!(chromecast_quality_params("1.5 Mbps"), Some((Some(480), 1_500_000)));
        assert_eq!(
            to_absolute_url("http://192.168.0.2:8096/Videos/1/stream"),
            "http://192.168.0.2:8096/Videos/1/stream"
        );
    }
}
