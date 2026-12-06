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

/// Registers Google Cast Web Sender SDK initialization callback and configures
/// `CastContext` with the Default Media Receiver as soon as the SDK loads.
pub fn init_cast_framework() {
    #[cfg(target_arch = "wasm32")]
    {
        if cast_context().is_some() {
            configure_cast_context();
            return;
        }
        let Some(win) = web_sys::window() else {
            return;
        };
        let cb = Closure::<dyn FnMut(bool)>::new(|available: bool| {
            if available {
                configure_cast_context();
            }
        });
        let _ = Reflect::set(
            &win,
            &JsValue::from_str("__onGCastApiAvailable"),
            cb.as_ref().unchecked_ref(),
        );
        cb.forget();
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
pub async fn request_cast_session() -> Result<String, String> {
    #[cfg(target_arch = "wasm32")]
    {
        configure_cast_context();
        let ctx = cast_context().ok_or_else(|| "Cast SDK not available".to_string())?;
        let prom_val = call_method(&ctx, "requestSession", &Array::new())?;
        let promise: Promise = prom_val
            .dyn_into()
            .map_err(|_| "requestSession did not return a Promise".to_string())?;
        JsFuture::from(promise)
            .await
            .map_err(|e| format!("Cast session cancelled or failed: {e:?}"))?;
        Ok(connected_device_name().unwrap_or_else(|| "Chromecast".to_string()))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err("Cast SDK unavailable outside wasm32".into())
    }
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
