use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlSelectElement, HtmlTextAreaElement};
use yew::prelude::*;

use crate::api;
use crate::build_info::web_build_commit;
use crate::icons;
use crate::models::*;
use crate::router::Route;

const WEB_VERSION: &str = env!("CARGO_PKG_VERSION");

fn format_build_commit(commit: &str, dirty: bool) -> String {
    let c = commit.trim();
    let base = if c.is_empty() { "unknown" } else { c };
    if dirty {
        format!("{base}-dirty")
    } else {
        base.to_string()
    }
}

fn format_version_with_commit(version: &str, commit: &str, dirty: bool) -> String {
    let v = version.trim();
    let c = format_build_commit(commit, dirty);
    format!("{v} ({c})")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RankedProvider {
    pub name: String,
    pub enabled: bool,
}

impl Default for RankedProvider {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LibrarySettings {
    pub enabled: bool,
    pub preferred_download_language: String,
    pub country_region: String,
    pub prefer_embedded_titles: bool,
    pub disable_embedded_subtitles: String,
    pub real_time_monitoring: bool,
    pub auto_add_to_collection: bool,
    pub auto_refresh_interval: String,
    pub save_nfo: bool,
    pub similar_providers: Vec<RankedProvider>,
    pub save_artwork_into_media_folders: bool,
    pub enable_chapter_images: bool,
    pub extract_chapter_images_during_scan: bool,
    pub save_subtitles_into_media_folders: bool,
}

impl Default for LibrarySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            preferred_download_language: String::new(),
            country_region: String::new(),
            prefer_embedded_titles: false,
            disable_embedded_subtitles: "Allow All".into(),
            real_time_monitoring: true,
            auto_add_to_collection: false,
            auto_refresh_interval: "Never".into(),
            save_nfo: false,
            similar_providers: vec![
                RankedProvider {
                    name: "TheMovieDb".into(),
                    enabled: false,
                },
                RankedProvider {
                    name: "Local Genre/Tag".into(),
                    enabled: true,
                },
            ],
            save_artwork_into_media_folders: false,
            enable_chapter_images: false,
            extract_chapter_images_during_scan: false,
            save_subtitles_into_media_folders: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UserExtendedPolicy {
    pub allow_remote_connections: bool,
    pub allow_manage_collections: bool,
    pub allow_edit_subtitles: bool,
    pub allow_live_tv: bool,
    pub allow_live_tv_recording: bool,
    pub allow_media_playback: bool,
    pub allow_audio_transcoding: bool,
    pub allow_video_transcoding: bool,
    pub allow_remuxing: bool,
    pub force_remote_transcoding: bool,
    pub bitrate_limit_mbps: String,
    pub syncplay_access: String,
    pub allow_delete_all: bool,
    pub allow_remote_control_users: bool,
    pub allow_remote_control_shared: bool,
    pub allow_downloads: bool,
    pub max_failed_logins: String,
    pub max_sessions: String,
}

impl Default for UserExtendedPolicy {
    fn default() -> Self {
        Self {
            allow_remote_connections: true,
            allow_manage_collections: false,
            allow_edit_subtitles: false,
            allow_live_tv: true,
            allow_live_tv_recording: true,
            allow_media_playback: true,
            allow_audio_transcoding: true,
            allow_video_transcoding: true,
            allow_remuxing: true,
            force_remote_transcoding: false,
            bitrate_limit_mbps: String::new(),
            syncplay_access: "CreateAndJoinGroups".into(),
            allow_delete_all: true,
            allow_remote_control_users: true,
            allow_remote_control_shared: true,
            allow_downloads: true,
            max_failed_logins: "-1".into(),
            max_sessions: "0".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AdminConfig {
    // Libraries -> Display
    pub date_added_behavior: String,
    pub display_folder_view: bool,
    pub display_specials_within_seasons: bool,
    pub group_movies_into_collections: bool,
    pub group_shows_into_collections: bool,
    pub enable_external_content_in_suggestions: bool,
    // Libraries -> Metadata
    pub chapter_interval: u32,
    pub chapter_resolution: String,
    // Libraries -> NFO
    pub nfo_user_watch_data: String,
    pub nfo_save_image_paths: bool,
    pub nfo_enable_path_substitution: bool,
    pub nfo_copy_extrafanart: bool,
    // Playback -> Transcoding
    pub hwaccel: String,
    pub allow_hevc_encoding: bool,
    pub allow_av1_encoding: bool,
    pub tonemapping_algo: String,
    pub tonemapping_range: String,
    pub tonemapping_desat: String,
    pub tonemapping_peak: String,
    pub tonemapping_param: String,
    pub transcoding_threads: String,
    pub ffmpeg_path: String,
    pub transcode_path: String,
    pub fallback_font_path: String,
    pub enable_fallback_fonts: bool,
    pub enable_vbr_audio: bool,
    pub audio_boost_downmix: String,
    pub stereo_downmix_algo: String,
    pub audio_seek_strategy: String,
    pub max_muxing_queue_size: String,
    pub encoding_preset: String,
    pub h265_crf: String,
    pub h264_crf: String,
    pub deinterlace_method: String,
    pub deinterlace_double_rate: bool,
    pub allow_subtitle_extraction_on_fly: bool,
    pub throttle_transcodes: bool,
    pub delete_segments: bool,
    pub throttle_after: String,
    pub time_to_keep_segments: String,
    // Playback -> Resume
    pub min_resume_pct: u32,
    pub max_resume_pct: u32,
    pub min_audiobook_resume_mins: u32,
    pub audiobook_remaining_mins: u32,
    pub min_resume_duration_secs: u32,
    // Playback -> Streaming
    pub internet_bitrate_limit_mbps: String,
    // Per-library, per-user & custom device names
    pub library_settings: HashMap<String, LibrarySettings>,
    pub user_policies: HashMap<String, UserExtendedPolicy>,
    pub device_names: HashMap<String, String>,
}

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            date_added_behavior: "Use file creation date".into(),
            display_folder_view: false,
            display_specials_within_seasons: true,
            group_movies_into_collections: false,
            group_shows_into_collections: false,
            enable_external_content_in_suggestions: true,
            chapter_interval: 0,
            chapter_resolution: "Match Source".into(),
            nfo_user_watch_data: "None".into(),
            nfo_save_image_paths: true,
            nfo_enable_path_substitution: true,
            nfo_copy_extrafanart: false,
            hwaccel: "Apple VideoToolbox".into(),
            allow_hevc_encoding: false,
            allow_av1_encoding: false,
            tonemapping_algo: "BT.2390".into(),
            tonemapping_range: "Auto".into(),
            tonemapping_desat: "0".into(),
            tonemapping_peak: "100".into(),
            tonemapping_param: String::new(),
            transcoding_threads: "Auto".into(),
            ffmpeg_path: "Native libav (embedded)".into(),
            transcode_path: String::new(),
            fallback_font_path: String::new(),
            enable_fallback_fonts: false,
            enable_vbr_audio: false,
            audio_boost_downmix: "2".into(),
            stereo_downmix_algo: "None".into(),
            audio_seek_strategy: "TimestampAndAudio".into(),
            max_muxing_queue_size: "2048".into(),
            encoding_preset: "Auto".into(),
            h265_crf: "28".into(),
            h264_crf: "23".into(),
            deinterlace_method: "Yet Another Deinterlacing Filter (YADIF)".into(),
            deinterlace_double_rate: false,
            allow_subtitle_extraction_on_fly: true,
            throttle_transcodes: false,
            delete_segments: false,
            throttle_after: "180".into(),
            time_to_keep_segments: "720".into(),
            min_resume_pct: 5,
            max_resume_pct: 90,
            min_audiobook_resume_mins: 5,
            audiobook_remaining_mins: 5,
            min_resume_duration_secs: 300,
            internet_bitrate_limit_mbps: String::new(),
            library_settings: HashMap::new(),
            user_policies: HashMap::new(),
            device_names: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct ServerGeneralState {
    server_name: String,
    ui_culture: String,
    cache_path: String,
    metadata_path: String,
    quick_connect: bool,
    scan_concurrency: String,
    image_encoding_limit: String,
    metadata_language: String,
    metadata_country: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct BrandingState {
    splashscreen_enabled: bool,
    login_disclaimer: String,
    custom_css: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct CountsState {
    movies: i64,
    series: i64,
    episodes: i64,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
struct FsEntryDto {
    name: String,
    path: String,
    #[serde(rename = "Type", default)]
    entry_type: String,
}

#[derive(Properties, PartialEq)]
struct DirectoryChooserProps {
    auth: SessionAuth,
    value: String,
    on_change: Callback<String>,
}

#[function_component(DirectoryChooser)]
fn directory_chooser(props: &DirectoryChooserProps) -> Html {
    let entries = use_state(Vec::<FsEntryDto>::new);
    let parent = use_state(|| Option::<String>::None);
    let browse_error = use_state(|| Option::<String>::None);

    let load_dir = {
        let auth = props.auth.clone();
        let entries = entries.clone();
        let parent = parent.clone();
        let browse_error = browse_error.clone();
        Callback::from(move |path: String| {
            let auth = auth.clone();
            let entries = entries.clone();
            let parent = parent.clone();
            let browse_error = browse_error.clone();
            spawn_local(async move {
                browse_error.set(None);
                if path.trim().is_empty() {
                    parent.set(None);
                    match api::get_json::<Vec<FsEntryDto>>("/Environment/Drives", Some(&auth.token))
                        .await
                    {
                        Ok(list) => entries.set(list),
                        Err(e) => browse_error.set(Some(e)),
                    }
                } else {
                    let enc = js_sys::encode_uri_component(&path);
                    let url = format!("/Environment/DirectoryContents?path={enc}&includeDirectories=true");
                    let p_url = format!("/Environment/ParentPath?path={enc}");
                    match api::get_json::<Vec<FsEntryDto>>(&url, Some(&auth.token)).await {
                        Ok(list) => {
                            entries.set(list);
                            let p = api::get_json::<Option<String>>(&p_url, Some(&auth.token))
                                .await
                                .ok()
                                .flatten();
                            parent.set(p);
                        }
                        Err(e) => browse_error.set(Some(e)),
                    }
                }
            });
        })
    };

    // Initial load of top-level media volume drives/folders
    {
        let load_dir = load_dir.clone();
        let initial = props.value.clone();
        use_effect_with((), move |_| {
            load_dir.emit(initial);
            || ()
        });
    }

    let cur_val = props.value.clone();

    html! {
        <div class="jf-dir-chooser">
            <label class="jf-dir-label">{"Folder"}</label>
            <div class="jf-dir-input-row">
                <input
                    type="text"
                    class="jf-input jf-dir-input"
                    placeholder="Select or enter a folder in the media volume"
                    value={cur_val.clone()}
                    oninput={Callback::from({
                        let on_change = props.on_change.clone();
                        move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            on_change.emit(i.value());
                        }
                    })}
                />
                <button
                    type="button"
                    class="jf-icon-btn"
                    title="Browse folder"
                    onclick={Callback::from({
                        let load_dir = load_dir.clone();
                        let val = cur_val.clone();
                        move |_| load_dir.emit(val.clone())
                    })}
                >{icons::search(19)}</button>
            </div>

            {
                if let Some(err) = (*browse_error).clone() {
                    html! { <div class="jf-field-help" style="color:#ef5350;">{err}</div> }
                } else {
                    html! {}
                }
            }

            <div class="jf-dir-list">
                {
                    if let Some(p) = (*parent).clone() {
                        let on_change = props.on_change.clone();
                        let load_dir = load_dir.clone();
                        html! {
                            <button
                                type="button"
                                class="jf-dir-row"
                                onclick={Callback::from(move |_| {
                                    on_change.emit(p.clone());
                                    load_dir.emit(p.clone());
                                })}
                            >
                                <span>{".."}</span>
                                <span class="jf-dir-arrow">{"→"}</span>
                            </button>
                        }
                    } else if !cur_val.trim().is_empty() {
                        let on_change = props.on_change.clone();
                        let load_dir = load_dir.clone();
                        html! {
                            <button
                                type="button"
                                class="jf-dir-row"
                                onclick={Callback::from(move |_| {
                                    on_change.emit(String::new());
                                    load_dir.emit(String::new());
                                })}
                            >
                                <span>{".. (Media Volumes)"}</span>
                                <span class="jf-dir-arrow">{"→"}</span>
                            </button>
                        }
                    } else {
                        html! {}
                    }
                }
                {
                    if entries.is_empty() {
                        html! { <div class="jf-dir-empty">{"No subfolders in this directory."}</div> }
                    } else {
                        html! {
                            for entries.iter().map(|entry| {
                                let p = entry.path.clone();
                                let label = if entry.name.starts_with('/') {
                                    entry.name.clone()
                                } else {
                                    entry.path.clone()
                                };
                                let on_change = props.on_change.clone();
                                let load_dir = load_dir.clone();
                                html! {
                                    <button
                                        type="button"
                                        class="jf-dir-row"
                                        onclick={Callback::from(move |_| {
                                            on_change.emit(p.clone());
                                            load_dir.emit(p.clone());
                                        })}
                                    >
                                        <span>{label}</span>
                                        <span class="jf-dir-arrow">{"→"}</span>
                                    </button>
                                }
                            })
                        }
                    }
                }
            </div>
        </div>
    }
}

#[derive(Properties, PartialEq)]
pub struct AdminDashboardProps {
    pub auth: SessionAuth,
    pub active_tab: String,
    pub server_info: PublicSystemInfo,
    pub on_navigate: Callback<Route>,
    pub on_toast: Callback<String>,
    pub on_libraries_changed: Callback<()>,
}

pub(crate) fn admin_select(
    label: &str,
    value: &str,
    options: &[(&str, &str)],
    help: Option<&str>,
    on_change: Callback<String>,
) -> Html {
    html! {
        <div class="jf-field">
            <label>{label}</label>
            <select
                class="jf-input"
                value={value.to_string()}
                onchange={Callback::from(move |e: Event| {
                    let s: HtmlSelectElement = e.target_unchecked_into();
                    on_change.emit(s.value());
                })}
            >
                {
                    for options.iter().map(|(val, lbl)| html! {
                        <option value={(*val).to_string()} selected={*val == value}>{*lbl}</option>
                    })
                }
            </select>
            {
                if let Some(h) = help {
                    html! { <div class="jf-field-help">{h}</div> }
                } else {
                    html! {}
                }
            }
        </div>
    }
}

/// Copies `text` through the async clipboard API. Returns false when the API is
/// unavailable (for example on plain HTTP) so the caller can tell the user.
fn copy_to_clipboard(text: &str) -> bool {
    let Some(win) = web_sys::window() else {
        return false;
    };
    let nav: JsValue = win.navigator().into();
    let Ok(clipboard) = js_sys::Reflect::get(&nav, &JsValue::from_str("clipboard")) else {
        return false;
    };
    if clipboard.is_undefined() || clipboard.is_null() {
        return false;
    }
    let Ok(write) = js_sys::Reflect::get(&clipboard, &JsValue::from_str("writeText")) else {
        return false;
    };
    let Ok(write) = write.dyn_into::<js_sys::Function>() else {
        return false;
    };
    write.call1(&clipboard, &JsValue::from_str(text)).is_ok()
}

/// Texts of a dialog that shows a secret once.
struct ShownOnceText {
    title: &'static str,
    help: &'static str,
    copied: &'static str,
    copy_unavailable: &'static str,
}

const ONE_TIME_PASSWORD_TEXT: ShownOnceText = ShownOnceText {
    title: "One-time password",
    help: "Give this password to the user. It is shown only once and cannot be retrieved \
           again. They should change it after signing in.",
    copied: "Password copied",
    copy_unavailable: "Copy is not available here; select the password and copy it manually",
};

const NEW_API_KEY_TEXT: ShownOnceText = ShownOnceText {
    title: "New API key",
    help: "Enter this key in the app that will use it. It is shown only once and cannot be \
           retrieved again.",
    copied: "API key copied",
    copy_unavailable: "Copy is not available here; select the key and copy it manually",
};

/// Shows the secret in `secret` (if any) with a copy button; closing the dialog clears it.
fn shown_once_dialog(
    text: &ShownOnceText,
    secret: &UseStateHandle<Option<String>>,
    on_toast: &Callback<String>,
) -> Html {
    let Some(value) = (**secret).clone() else {
        return html! {};
    };
    let close = {
        let secret = secret.clone();
        Callback::from(move |_: MouseEvent| secret.set(None))
    };
    let copy = {
        let value = value.clone();
        let on_toast = on_toast.clone();
        let (copied, copy_unavailable) = (text.copied, text.copy_unavailable);
        Callback::from(move |_: MouseEvent| {
            if copy_to_clipboard(&value) {
                on_toast.emit(copied.to_string());
            } else {
                on_toast.emit(copy_unavailable.to_string());
            }
        })
    };
    html! {
        <div class="jf-modal-backdrop">
            <div class="jf-modal">
                <div class="jf-modal-head">
                    <span>{text.title}</span>
                    <button onclick={close.clone()}>{"✕"}</button>
                </div>
                <div class="jf-field-help">{text.help}</div>
                <div class="jf-field">
                    <input class="jf-input" readonly=true value={value} />
                </div>
                <div class="jf-modal-actions">
                    <button type="button" class="jf-btn-secondary" onclick={copy}>{"Copy"}</button>
                    <button type="button" class="jf-btn-primary" onclick={close}>{"Done"}</button>
                </div>
            </div>
        </div>
    }
}

const PARENTAL_RATINGS: &[(&str, &str)] = &[
    ("Unrestricted", "Unrestricted"),
    ("0", "G"),
    ("7", "TV-Y7"),
    ("10", "PG"),
    ("13", "PG-13"),
    ("14", "TV-14"),
    ("17", "R"),
];

/// Shown under the parental rating select: the limit hides only items that have a rating.
const PARENTAL_RATING_HELP: &str = "Items without a rating — no <mpaa> in an NFO — stay \
    visible. Use Library Access for strict separation.";

fn admin_check_disabled(label: &str, checked: bool, disabled: bool, on_toggle: Callback<bool>) -> Html {
    html! {
        <div class="jf-check-field">
            <label class="jf-check-row">
                <input
                    type="checkbox"
                    checked={checked}
                    disabled={disabled}
                    onchange={Callback::from(move |e: Event| {
                        let i: HtmlInputElement = e.target_unchecked_into();
                        on_toggle.emit(i.checked());
                    })}
                />
                <span>{label}</span>
            </label>
        </div>
    }
}

pub(crate) fn admin_check(label: &str, checked: bool, help: Option<&str>, on_toggle: Callback<bool>) -> Html {
    html! {
        <div class="jf-check-field">
            <label class="jf-check-row">
                <input
                    type="checkbox"
                    checked={checked}
                    onchange={Callback::from(move |e: Event| {
                        let i: HtmlInputElement = e.target_unchecked_into();
                        on_toggle.emit(i.checked());
                    })}
                />
                <span>{label}</span>
            </label>
            {
                if let Some(h) = help {
                    html! { <div class="jf-field-help">{h}</div> }
                } else {
                    html! {}
                }
            }
        </div>
    }
}

#[function_component(AdminDashboardView)]
pub fn admin_dashboard_view(props: &AdminDashboardProps) -> Html {
    let tab = if props.active_tab.is_empty() {
        "dashboard".to_string()
    } else {
        props.active_tab.clone()
    };

    let libs_expanded = use_state(|| true);
    let playback_expanded = use_state(|| true);
    let editing_device = use_state(|| Option::<Value>::None);
    let editing_device_name = use_state(String::new);
    let activity_filter = use_state(|| "All".to_string());
    let libraries = use_state(Vec::<VirtualFolderDto>::new);
    let views = use_state(Vec::<BaseItemDto>::new);
    let users = use_state(Vec::<UserDto>::new);
    let sessions = use_state(Vec::<Value>::new);
    let activity = use_state(Vec::<Value>::new);
    let api_keys = use_state(Vec::<Value>::new);
    let tasks = use_state(Vec::<Value>::new);
    let storage = use_state(|| json!({}));
    let system_info = use_state(SystemInfo::default);
    let counts = use_state(CountsState::default);
    let general = use_state(|| ServerGeneralState {
        server_name: props.server_info.server_name.clone(),
        ui_culture: "en-US".into(),
        quick_connect: true,
        metadata_language: "en".into(),
        metadata_country: "US".into(),
        ..Default::default()
    });
    let branding = use_state(BrandingState::default);
    let admin_cfg = use_state(AdminConfig::default);
    let reload_tick = use_state(|| 0u32);

    // Modals & sub-selection states
    let show_add_lib = use_state(|| false);
    let lib_name = use_state(String::new);
    let lib_type = use_state(String::new);
    let lib_path = use_state(String::new);
    let editing_lib = use_state(|| Option::<VirtualFolderDto>::None);
    let lib_menu_open = use_state(|| Option::<String>::None);
    let new_folder_path = use_state(String::new);
    let show_add_folder_input = use_state(|| false);

    let show_add_user = use_state(|| false);
    let new_user = use_state(String::new);
    let new_pass = use_state(String::new);
    let selected_user = use_state(|| Option::<UserDto>::None);
    let user_detail_tab = use_state(|| "profile".to_string());
    let user_menu_open = use_state(|| Option::<String>::None);
    let user_edit_admin = use_state(|| false);
    let user_edit_disabled = use_state(|| false);
    let user_edit_hidden = use_state(|| false);
    let user_edit_policy = use_state(UserPolicy::default);
    let one_time_password = use_state(|| Option::<String>::None);
    let user_new_pw = use_state(String::new);
    let user_confirm_pw = use_state(String::new);

    let key_app = use_state(String::new);
    let new_api_key = use_state(|| Option::<String>::None);
    let loading = use_state(|| true);

    // Load dashboard data
    {
        let auth = props.auth.clone();
        let loading = loading.clone();
        let libraries = libraries.clone();
        let views = views.clone();
        let users = users.clone();
        let sessions = sessions.clone();
        let activity = activity.clone();
        let api_keys = api_keys.clone();
        let tasks = tasks.clone();
        let storage = storage.clone();
        let system_info = system_info.clone();
        let counts = counts.clone();
        let general = general.clone();
        let branding = branding.clone();
        let admin_cfg = admin_cfg.clone();
        let tick = *reload_tick;
        use_effect_with(tick, move |_| {
            loading.set(true);
            spawn_local(async move {
                if let Ok(v) = api::get_json::<Vec<VirtualFolderDto>>(
                    "/Library/VirtualFolders",
                    Some(&auth.token),
                )
                .await
                {
                    libraries.set(v);
                }
                if let Ok(v) = api::fetch_views(&auth).await {
                    views.set(v);
                }
                if let Ok(u) = api::get_json::<Vec<UserDto>>("/Users", Some(&auth.token)).await {
                    users.set(u);
                }
                if let Ok(s) = api::get_json::<Vec<Value>>("/Sessions", Some(&auth.token)).await {
                    sessions.set(s);
                }
                if let Ok(a) = api::get_json::<Value>(
                    "/System/ActivityLog/Entries?Limit=15",
                    Some(&auth.token),
                )
                .await
                {
                    activity.set(
                        a.get("Items")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default(),
                    );
                }
                if let Ok(k) = api::get_json::<Value>("/Auth/Keys", Some(&auth.token)).await {
                    api_keys.set(
                        k.get("Items")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default(),
                    );
                }
                if let Ok(t) =
                    api::get_json::<Vec<Value>>("/ScheduledTasks", Some(&auth.token)).await
                {
                    tasks.set(t);
                }
                if let Ok(st) =
                    api::get_json::<Value>("/System/Info/Storage", Some(&auth.token)).await
                {
                    storage.set(st);
                }
                if let Ok(si) =
                    api::get_json::<SystemInfo>("/System/Info", Some(&auth.token)).await
                {
                    system_info.set(si);
                }
                if let Ok(c) = api::get_json::<Value>("/Items/Counts", Some(&auth.token)).await {
                    counts.set(CountsState {
                        movies: c.get("MovieCount").and_then(|v| v.as_i64()).unwrap_or(0),
                        series: c.get("SeriesCount").and_then(|v| v.as_i64()).unwrap_or(0),
                        episodes: c.get("EpisodeCount").and_then(|v| v.as_i64()).unwrap_or(0),
                    });
                }
                if let Ok(cfg) =
                    api::get_json::<Value>("/System/Configuration", Some(&auth.token)).await
                {
                    general.set(ServerGeneralState {
                        server_name: cfg
                            .get("ServerName")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Jellyfin Rust")
                            .to_string(),
                        ui_culture: cfg
                            .get("UICulture")
                            .and_then(|v| v.as_str())
                            .unwrap_or("en-US")
                            .to_string(),
                        cache_path: cfg
                            .get("CachePath")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        metadata_path: cfg
                            .get("MetadataPath")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        quick_connect: cfg
                            .get("QuickConnectAvailable")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true),
                        scan_concurrency: cfg
                            .get("LibraryScanFanoutConcurrency")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        image_encoding_limit: cfg
                            .get("ParallelImageEncodingLimit")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        metadata_language: cfg
                            .get("PreferredMetadataLanguage")
                            .and_then(|v| v.as_str())
                            .unwrap_or("en")
                            .to_string(),
                        metadata_country: cfg
                            .get("MetadataCountryCode")
                            .and_then(|v| v.as_str())
                            .unwrap_or("US")
                            .to_string(),
                    });
                    if let Some(ac) = cfg.get("AdminConfig")
                        && let Ok(parsed) = serde_json::from_value::<AdminConfig>(ac.clone())
                    {
                        admin_cfg.set(parsed);
                    }
                }
                if let Ok(br) =
                    api::get_json::<Value>("/Branding/Configuration", Some(&auth.token)).await
                {
                    branding.set(BrandingState {
                        splashscreen_enabled: br
                            .get("SplashscreenEnabled")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        login_disclaimer: br
                            .get("LoginDisclaimer")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        custom_css: br
                            .get("CustomCss")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
                loading.set(false);
            });
            || ()
        });
    }

    let switch_tab = {
        let on_navigate = props.on_navigate.clone();
        let selected_user = selected_user.clone();
        let editing_lib = editing_lib.clone();
        Callback::from(move |next_tab: &'static str| {
            selected_user.set(None);
            editing_lib.set(None);
            on_navigate.emit(Route::Dashboard {
                tab: next_tab.to_string(),
            });
        })
    };

    let save_server_config = {
        let auth = props.auth.clone();
        let general = general.clone();
        let admin_cfg = admin_cfg.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |msg: &'static str| {
            let auth = auth.clone();
            let g = (*general).clone();
            let ac = (*admin_cfg).clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                let body = json!({
                    "ServerName": g.server_name,
                    "UICulture": g.ui_culture,
                    "CachePath": g.cache_path,
                    "MetadataPath": g.metadata_path,
                    "QuickConnectAvailable": g.quick_connect,
                    "LibraryScanFanoutConcurrency": g.scan_concurrency,
                    "ParallelImageEncodingLimit": g.image_encoding_limit,
                    "PreferredMetadataLanguage": g.metadata_language,
                    "MetadataCountryCode": g.metadata_country,
                    "AdminConfig": ac
                });
                match api::post_empty("/System/Configuration", Some(&auth.token), Some(&body)).await
                {
                    Ok(_) => on_toast.emit(msg.to_string()),
                    Err(e) => on_toast.emit(format!("Save failed: {e}")),
                }
            });
        })
    };

    let on_scan_all = {
        let auth = props.auth.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                match api::post_empty("/Library/Refresh", Some(&auth.token), None).await {
                    Ok(_) => on_toast.emit("Library scan started".to_string()),
                    Err(e) => on_toast.emit(format!("Scan failed: {e}")),
                }
            });
        })
    };

    let on_restart_server = {
        let auth = props.auth.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                match api::post_empty("/System/Restart", Some(&auth.token), None).await {
                    Ok(_) => on_toast.emit("Server restarted".to_string()),
                    Err(e) => on_toast.emit(format!("Restart failed: {e}")),
                }
            });
        })
    };

    let on_shutdown_server = {
        let auth = props.auth.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                match api::post_empty("/System/Shutdown", Some(&auth.token), None).await {
                    Ok(_) => on_toast.emit("Server shutdown requested".to_string()),
                    Err(e) => on_toast.emit(format!("Shutdown failed: {e}")),
                }
            });
        })
    };

    let server_display_name = if general.server_name.trim().is_empty() {
        props.server_info.server_name.clone()
    } else {
        general.server_name.clone()
    };

    let is_lib_subtab = matches!(
        tab.as_str(),
        "libraries" | "libraries-display" | "libraries-metadata" | "libraries-nfo"
    );
    let is_playback_subtab = matches!(
        tab.as_str(),
        "playback-transcoding" | "playback-resume" | "playback-streaming" | "playback-trickplay"
    );

    html! {
        <div class="jf-admin-shell">
            <aside class="jf-admin-sidebar">
                <div class="jf-admin-brand">
                    {icons::jellyfin_logo(28)}
                    <div>
                        <div class="jf-admin-brand-name">{&server_display_name}</div>
                        <div class="jf-admin-brand-ver">{&props.server_info.version}</div>
                    </div>
                </div>

                <div class="jf-admin-nav-group">{"Server"}</div>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "dashboard").then_some("active"))}
                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("dashboard") })}
                >{icons::dashboard(18)}<span>{"Dashboard"}</span></button>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "general").then_some("active"))}
                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("general") })}
                >{icons::settings(18)}<span>{"General"}</span></button>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "branding").then_some("active"))}
                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("branding") })}
                >{icons::image_icon(18)}<span>{"Branding"}</span></button>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "users").then_some("active"))}
                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("users") })}
                >{icons::groups(18)}<span>{"Users"}</span></button>

                <button
                    class={classes!("jf-admin-nav-item", "jf-admin-nav-accordion", is_lib_subtab.then_some("open"))}
                    onclick={Callback::from({
                        let libs_expanded = libs_expanded.clone();
                        move |_| libs_expanded.set(!*libs_expanded)
                    })}
                >
                    <span style="display:inline-flex;align-items:center;gap:12px;">
                        {icons::folder(18)}<span>{"Libraries"}</span>
                    </span>
                    {if *libs_expanded { icons::arrow_up(15) } else { icons::arrow_down(15) }}
                </button>
                {
                    if *libs_expanded {
                        html! {
                            <div class="jf-admin-subnav">
                                <button
                                    class={classes!("jf-admin-subnav-item", (tab == "libraries").then_some("active"))}
                                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("libraries") })}
                                >{"Libraries"}</button>
                                <button
                                    class={classes!("jf-admin-subnav-item", (tab == "libraries-display").then_some("active"))}
                                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("libraries-display") })}
                                >{"Display"}</button>
                                <button
                                    class={classes!("jf-admin-subnav-item", (tab == "libraries-metadata").then_some("active"))}
                                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("libraries-metadata") })}
                                >{"Metadata"}</button>
                                <button
                                    class={classes!("jf-admin-subnav-item", (tab == "libraries-nfo").then_some("active"))}
                                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("libraries-nfo") })}
                                >{"NFO Settings"}</button>
                            </div>
                        }
                    } else {
                        html! {}
                    }
                }

                <button
                    class={classes!("jf-admin-nav-item", "jf-admin-nav-accordion", is_playback_subtab.then_some("open"))}
                    onclick={Callback::from({
                        let playback_expanded = playback_expanded.clone();
                        move |_| playback_expanded.set(!*playback_expanded)
                    })}
                >
                    <span style="display:inline-flex;align-items:center;gap:12px;">
                        {icons::play_circle(18)}<span>{"Playback"}</span>
                    </span>
                    {if *playback_expanded { icons::arrow_up(15) } else { icons::arrow_down(15) }}
                </button>
                {
                    if *playback_expanded {
                        html! {
                            <div class="jf-admin-subnav">
                                <button
                                    class={classes!("jf-admin-subnav-item", (tab == "playback-transcoding").then_some("active"))}
                                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("playback-transcoding") })}
                                >{"Transcoding"}</button>
                                <button
                                    class={classes!("jf-admin-subnav-item", (tab == "playback-resume").then_some("active"))}
                                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("playback-resume") })}
                                >{"Resume"}</button>
                                <button
                                    class={classes!("jf-admin-subnav-item", (tab == "playback-streaming").then_some("active"))}
                                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("playback-streaming") })}
                                >{"Streaming"}</button>
                                <button
                                    class={classes!("jf-admin-subnav-item", (tab == "playback-trickplay").then_some("active"))}
                                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("playback-trickplay") })}
                                >{"Trickplay"}</button>
                            </div>
                        }
                    } else {
                        html! {}
                    }
                }

                <div class="jf-admin-nav-group">{"Devices"}</div>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "devices").then_some("active"))}
                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("devices") })}
                >{icons::tv(18)}<span>{"Devices"}</span></button>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "activity").then_some("active"))}
                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("activity") })}
                >{icons::info_icon(18)}<span>{"Activity"}</span></button>

                <div class="jf-admin-nav-group">{"Live TV"}</div>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "livetv").then_some("active"))}
                    onclick={Callback::from({
                        let on_navigate = props.on_navigate.clone();
                        move |_| on_navigate.emit(Route::LiveTv)
                    })}
                >{icons::live_tv(18)}<span>{"Live TV"}</span></button>

                <div class="jf-admin-nav-group">{"Advanced"}</div>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "apikeys").then_some("active"))}
                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("apikeys") })}
                >{icons::settings(18)}<span>{"API Keys"}</span></button>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "tasks").then_some("active"))}
                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("tasks") })}
                >{icons::refresh(18)}<span>{"Scheduled Tasks"}</span></button>
                <button
                    class={classes!("jf-admin-nav-item", (tab == "plugins").then_some("active"))}
                    onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("plugins") })}
                >{icons::settings(18)}<span>{"Plugins"}</span></button>
            </aside>

            <section class="jf-admin-content">
                {
                    if *loading {
                        icons::page_spinner("Loading dashboard")
                    } else {
                        match tab.as_str() {
                        "dashboard" => render_overview(
                            &server_display_name,
                            &props.server_info.version,
                            &system_info,
                            &counts,
                            &sessions,
                            &activity,
                            &storage,
                            &on_scan_all,
                            &on_restart_server,
                            &on_shutdown_server,
                            &switch_tab,
                        ),
                        "general" => render_general(&general, &save_server_config),
                        "branding" => render_branding(&props.auth, &branding, &props.on_toast),
                        "users" => render_users(
                            &props.auth,
                            &users,
                            &libraries,
                            &admin_cfg,
                            &show_add_user,
                            &new_user,
                            &new_pass,
                            &selected_user,
                            &user_detail_tab,
                            &user_menu_open,
                            &user_edit_admin,
                            &user_edit_disabled,
                            &user_edit_hidden,
                            &user_edit_policy,
                            &one_time_password,
                            &user_new_pw,
                            &user_confirm_pw,
                            &reload_tick,
                            &save_server_config,
                            &props.on_toast,
                        ),
                        "libraries" => render_libraries(
                            &props.auth,
                            &libraries,
                            &views,
                            &admin_cfg,
                            &show_add_lib,
                            &lib_name,
                            &lib_type,
                            &lib_path,
                            &editing_lib,
                            &lib_menu_open,
                            &new_folder_path,
                            &show_add_folder_input,
                            &reload_tick,
                            &on_scan_all,
                            &save_server_config,
                            &props.on_toast,
                            &props.on_libraries_changed,
                        ),
                        "libraries-display" => render_libraries_display(&admin_cfg, &save_server_config),
                        "libraries-metadata" => render_libraries_metadata(&general, &admin_cfg, &save_server_config),
                        "libraries-nfo" => render_libraries_nfo(&users, &admin_cfg, &save_server_config),
                        "playback-transcoding" => render_playback_transcoding(&admin_cfg, &save_server_config),
                        "playback-resume" => render_playback_resume(&admin_cfg, &save_server_config),
                        "playback-streaming" => render_playback_streaming(&admin_cfg, &save_server_config),
                        "playback-trickplay" => html! {
                            <crate::trickplay_settings::TrickplayPage auth={props.auth.clone()} on_toast={props.on_toast.clone()} />
                        },
                        "devices" => render_devices(
                            &props.auth,
                            &sessions,
                            &admin_cfg,
                            &editing_device,
                            &editing_device_name,
                            &reload_tick,
                            &save_server_config,
                            &props.on_toast,
                        ),
                        "activity" => render_activity(&activity, &activity_filter),
                        "apikeys" => render_api_keys(
                            &props.auth,
                            &api_keys,
                            &key_app,
                            &new_api_key,
                            &reload_tick,
                            &props.on_toast,
                        ),
                        "tasks" => render_tasks(&props.auth, &tasks, &reload_tick, &props.on_toast),
                        "plugins" => html! {
                            <crate::plugins_page::PluginsPage auth={props.auth.clone()} on_toast={props.on_toast.clone()} />
                        },
                        _ => render_overview(
                            &server_display_name,
                            &props.server_info.version,
                            &system_info,
                            &counts,
                            &sessions,
                            &activity,
                            &storage,
                            &on_scan_all,
                            &on_restart_server,
                            &on_shutdown_server,
                            &switch_tab,
                        ),
                        }
                    }
                }
            </section>
        </div>
    }
}

#[allow(clippy::too_many_arguments)]
fn render_overview(
    server_name: &str,
    version: &str,
    system_info: &SystemInfo,
    counts: &CountsState,
    sessions: &[Value],
    activity: &[Value],
    storage: &Value,
    on_scan_all: &Callback<MouseEvent>,
    on_restart: &Callback<MouseEvent>,
    on_shutdown: &Callback<MouseEvent>,
    switch_tab: &Callback<&'static str>,
) -> Html {
    let server_ver = format_version_with_commit(
        if system_info.version.trim().is_empty() {
            version
        } else {
            &system_info.version
        },
        &system_info.build_commit,
        system_info.build_dirty,
    );
    // The page's commit carries its own "-dirty" suffix.
    let web_ver = format_version_with_commit(WEB_VERSION, &web_build_commit(), false);
    let path_rows: &[(&str, &str)] = &[
        ("Cache", "CacheFolder"),
        ("Image Cache", "ImageCacheFolder"),
        ("Program Data", "ProgramDataFolder"),
        ("Logs", "LogFolder"),
        ("Metadata", "InternalMetadataFolder"),
        ("Transcodes", "TranscodingTempFolder"),
        ("Web", "WebFolder"),
    ];

    html! {
        <div class="jf-admin-overview-grid">
            // Column 1: Server Info, Actions, Counts, Active Devices
            <div class="jf-admin-col">
                <div class="jf-admin-col-head">
                    <button class="jf-admin-section-link" onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("general") })}>
                        <span>{"Server"}</span>{icons::chevron_right(18)}
                    </button>
                </div>
                <div class="jf-admin-card jf-server-info-card">
                    <div class="jf-kv-row"><span>{"Server name"}</span><span>{server_name}</span></div>
                    <div class="jf-kv-row"><span>{"Server version"}</span><span>{server_ver}</span></div>
                    <div class="jf-kv-row"><span>{"Web version"}</span><span>{web_ver}</span></div>
                    <div class="jf-kv-row"><span>{"Build version"}</span><span>{version}</span></div>
                </div>

                <div class="jf-admin-action-row">
                    <button class="jf-btn jf-btn-primary" onclick={on_scan_all.clone()}>
                        {icons::refresh(16)}<span>{"Scan All Libraries"}</span>
                    </button>
                    <button class="jf-btn jf-btn-danger" onclick={on_restart.clone()}>
                        {icons::replay(16)}<span>{"Restart"}</span>
                    </button>
                    <button class="jf-btn jf-btn-danger" onclick={on_shutdown.clone()}>
                        {icons::logout(16)}<span>{"Shutdown"}</span>
                    </button>
                </div>

                <div class="jf-admin-counts-row">
                    <div class="jf-admin-count-card">
                        <div>
                            <div class="jf-count-label">{"Movies"}</div>
                            <div class="jf-count-val">{counts.movies}</div>
                        </div>
                        <span class="jf-count-icon">{icons::movie(28)}</span>
                    </div>
                    <div class="jf-admin-count-card">
                        <div style="display:flex;gap:22px;">
                            <div>
                                <div class="jf-count-label">{"Series"}</div>
                                <div class="jf-count-val">{counts.series}</div>
                            </div>
                            <div>
                                <div class="jf-count-label">{"Episodes"}</div>
                                <div class="jf-count-val">{counts.episodes}</div>
                            </div>
                        </div>
                        <span class="jf-count-icon">{icons::tv(28)}</span>
                    </div>
                </div>

                <div class="jf-admin-col-head" style="margin-top:22px;">
                    <button class="jf-admin-section-link" onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("devices") })}>
                        <span>{"Devices"}</span>{icons::chevron_right(18)}
                    </button>
                </div>
                <div class="jf-device-cards">
                    {
                        if sessions.is_empty() {
                            html! { <div class="jf-admin-card" style="color:var(--text-muted);font-size:13px;">{"No active devices."}</div> }
                        } else {
                            html! {
                                for sessions.iter().map(|s| {
                                    let client = s.get("Client").and_then(|v| v.as_str()).unwrap_or("Web Client");
                                    let device = s.get("DeviceName").and_then(|v| v.as_str()).unwrap_or("Browser");
                                    let ver = s.get("ApplicationVersion").and_then(|v| v.as_str()).unwrap_or("10.10.0");
                                    let user = s.get("UserName").and_then(|v| v.as_str()).unwrap_or("User");
                                    html! {
                                        <div class="jf-device-card">
                                            <div class="jf-device-card-top">
                                                <div class="jf-device-card-head">
                                                    <span class="jf-device-icon">{icons::tv(22)}</span>
                                                    <div>
                                                        <div style="font-weight:600;font-size:14px;">{device}</div>
                                                        <div style="font-size:12px;opacity:0.9;">{format!("{client} {ver}")}</div>
                                                    </div>
                                                </div>
                                                <div style="font-size:12px;margin-top:28px;opacity:0.92;">{"Last activity less than a minute ago"}</div>
                                            </div>
                                            <div class="jf-device-card-foot">
                                                <span>{user}</span>
                                            </div>
                                        </div>
                                    }
                                })
                            }
                        }
                    }
                </div>
            </div>

            // Column 2: Activity
            <div class="jf-admin-col">
                <div class="jf-admin-col-head">
                    <button class="jf-admin-section-link" onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("activity") })}>
                        <span>{"Activity"}</span>{icons::chevron_right(18)}
                    </button>
                </div>
                <div class="jf-admin-card jf-activity-feed">
                    {
                        if activity.is_empty() {
                            html! { <div style="color:var(--text-muted);font-size:13px;">{"No recent activity."}</div> }
                        } else {
                            html! {
                                for activity.iter().take(7).map(|a| {
                                    let name = a.get("Name").and_then(|v| v.as_str()).unwrap_or("Event");
                                    let date = a.get("Date").and_then(|v| v.as_str()).unwrap_or("");
                                    let short_date = date.get(..19).unwrap_or(date).replace('T', " ");
                                    html! {
                                        <div class="jf-activity-item">
                                            <span class="jf-activity-dot">{icons::info_icon(16)}</span>
                                            <div>
                                                <div class="jf-activity-title">{name}</div>
                                                <div class="jf-activity-meta">{short_date}</div>
                                            </div>
                                        </div>
                                    }
                                })
                            }
                        }
                    }
                </div>
            </div>

            // Column 3: Paths
            <div class="jf-admin-col">
                <div class="jf-admin-col-head">
                    <button class="jf-admin-section-link" onclick={Callback::from({ let s = switch_tab.clone(); move |_| s.emit("general") })}>
                        <span>{"Paths"}</span>{icons::chevron_right(18)}
                    </button>
                </div>
                <div class="jf-admin-card jf-paths-list">
                    {
                        for path_rows.iter().map(|(label, key)| {
                            let path_str = storage
                                .get(*key)
                                .and_then(|v| v.get("Path"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("—");
                            html! {
                                <div class="jf-path-item">
                                    <div class="jf-path-label">{*label}</div>
                                    <div class="jf-path-val">{path_str}</div>
                                    <div class="jf-path-bar"><div class="jf-path-bar-fill" /></div>
                                </div>
                            }
                        })
                    }
                </div>
            </div>
        </div>
    }
}

fn render_general(
    general: &UseStateHandle<ServerGeneralState>,
    save_server_config: &Callback<&'static str>,
) -> Html {
    let g = (**general).clone();
    let on_submit = {
        let save_server_config = save_server_config.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            save_server_config.emit("General server settings saved");
        })
    };

    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={on_submit}>
                <h2 class="jf-settings-section-title">{"Settings"}</h2>
                <div class="jf-field">
                    <label>{"Server name"}</label>
                    <input
                        class="jf-input"
                        value={g.server_name.clone()}
                        oninput={Callback::from({
                            let general = general.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                let mut next = (*general).clone();
                                next.server_name = i.value();
                                general.set(next);
                            }
                        })}
                    />
                    <div class="jf-field-help">{"This name will be used to identify the server and will default to the server's hostname."}</div>
                </div>
                {admin_select(
                    "Preferred display language",
                    &g.ui_culture,
                    &[
                        ("en-US", "English"),
                        ("hu-HU", "Hungarian (Magyar)"),
                        ("de-DE", "German (Deutsch)"),
                        ("fr-FR", "French (Français)"),
                        ("es-ES", "Spanish (Español)"),
                    ],
                    Some("Translating Jellyfin is an ongoing project."),
                    Callback::from({
                        let general = general.clone();
                        move |v: String| {
                            let mut next = (*general).clone();
                            next.ui_culture = v;
                            general.set(next);
                        }
                    }),
                )}

                <h2 class="jf-settings-section-title">{"Paths"}</h2>
                <div class="jf-field">
                    <label>{"Cache path"}</label>
                    <input
                        class="jf-input"
                        value={g.cache_path.clone()}
                        placeholder="Leave blank to use server default"
                        oninput={Callback::from({
                            let general = general.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                let mut next = (*general).clone();
                                next.cache_path = i.value();
                                general.set(next);
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Specify a custom location for server cache files such as images. Leave blank to use the server default."}</div>
                </div>
                <div class="jf-field">
                    <label>{"Metadata path"}</label>
                    <input
                        class="jf-input"
                        value={g.metadata_path.clone()}
                        placeholder="Leave blank to use server default"
                        oninput={Callback::from({
                            let general = general.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                let mut next = (*general).clone();
                                next.metadata_path = i.value();
                                general.set(next);
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Specify a custom location for downloaded artwork and metadata."}</div>
                </div>

                <h2 class="jf-settings-section-title">{"Quick Connect"}</h2>
                {admin_check(
                    "Enable Quick Connect on this server",
                    g.quick_connect,
                    None,
                    Callback::from({
                        let general = general.clone();
                        move |v: bool| {
                            let mut next = (*general).clone();
                            next.quick_connect = v;
                            general.set(next);
                        }
                    }),
                )}

                <h2 class="jf-settings-section-title">{"Performance"}</h2>
                <div class="jf-field">
                    <label>{"Parallel library scan tasks limit"}</label>
                    <input
                        class="jf-input"
                        value={g.scan_concurrency.clone()}
                        placeholder="Auto (CPU core count)"
                        oninput={Callback::from({
                            let general = general.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                let mut next = (*general).clone();
                                next.scan_concurrency = i.value();
                                general.set(next);
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Maximum number of parallel tasks during library scans. Leaving this empty will choose a limit based on your system's core count."}</div>
                </div>
                <div class="jf-field">
                    <label>{"Parallel image encoding limit"}</label>
                    <input
                        class="jf-input"
                        value={g.image_encoding_limit.clone()}
                        placeholder="Auto (CPU core count)"
                        oninput={Callback::from({
                            let general = general.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                let mut next = (*general).clone();
                                next.image_encoding_limit = i.value();
                                general.set(next);
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Maximum number of image encodings that are allowed to run in parallel. Leaving this empty will choose a limit based on your system's core count."}</div>
                </div>

                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
            </form>
        </div>
    }
}

fn render_branding(
    auth: &SessionAuth,
    branding: &UseStateHandle<BrandingState>,
    on_toast: &Callback<String>,
) -> Html {
    let b = (**branding).clone();
    let on_save = {
        let auth = auth.clone();
        let branding = branding.clone();
        let on_toast = on_toast.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let auth = auth.clone();
            let cur = (*branding).clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                let body = json!({
                    "SplashscreenEnabled": cur.splashscreen_enabled,
                    "LoginDisclaimer": cur.login_disclaimer,
                    "CustomCss": cur.custom_css
                });
                match api::post_empty(
                    "/System/Configuration/branding",
                    Some(&auth.token),
                    Some(&body),
                )
                .await
                {
                    Ok(_) => on_toast.emit("Branding settings saved".to_string()),
                    Err(e) => on_toast.emit(format!("Save failed: {e}")),
                }
            });
        })
    };

    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={on_save}>
                <h2 class="jf-settings-section-title">{"Branding"}</h2>
                <div class="jf-branding-splash-row">
                    <div class="jf-branding-splash-preview">
                        {icons::image_icon(44)}
                    </div>
                    <div style="flex:1;display:flex;flex-direction:column;gap:10px;">
                        {admin_check(
                            "Enable the splash screen image",
                            b.splashscreen_enabled,
                            Some("Custom images should be in a 16x9 aspect ratio at a minimum size of 1920x1080."),
                            Callback::from({
                                let branding = branding.clone();
                                move |v: bool| {
                                    let mut next = (*branding).clone();
                                    next.splashscreen_enabled = v;
                                    branding.set(next);
                                }
                            }),
                        )}
                        <button type="button" class="jf-btn jf-btn-ghost" disabled={!b.splashscreen_enabled}>{"Upload Custom Image"}</button>
                        <button type="button" class="jf-btn jf-btn-ghost" disabled={!b.splashscreen_enabled}>{"Delete Custom Image"}</button>
                    </div>
                </div>

                <div class="jf-field">
                    <label>{"Login disclaimer"}</label>
                    <textarea
                        class="jf-input"
                        rows="4"
                        value={b.login_disclaimer.clone()}
                        oninput={Callback::from({
                            let branding = branding.clone();
                            move |e: InputEvent| {
                                let t: HtmlTextAreaElement = e.target_unchecked_into();
                                let mut next = (*branding).clone();
                                next.login_disclaimer = t.value();
                                branding.set(next);
                            }
                        })}
                    />
                    <div class="jf-field-help">{"A message that will be displayed at the bottom of the login page."}</div>
                </div>

                <div class="jf-field">
                    <label>{"Custom CSS code"}</label>
                    <textarea
                        class="jf-input"
                        rows="5"
                        value={b.custom_css.clone()}
                        oninput={Callback::from({
                            let branding = branding.clone();
                            move |e: InputEvent| {
                                let t: HtmlTextAreaElement = e.target_unchecked_into();
                                let mut next = (*branding).clone();
                                next.custom_css = t.value();
                                branding.set(next);
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Apply your custom CSS code for theming/branding on the web interface."}</div>
                </div>

                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
            </form>
        </div>
    }
}

#[allow(clippy::too_many_arguments)]
fn render_users(
    auth: &SessionAuth,
    users: &[UserDto],
    libraries: &[VirtualFolderDto],
    admin_cfg: &UseStateHandle<AdminConfig>,
    show_add_user: &UseStateHandle<bool>,
    new_user: &UseStateHandle<String>,
    new_pass: &UseStateHandle<String>,
    selected_user: &UseStateHandle<Option<UserDto>>,
    user_detail_tab: &UseStateHandle<String>,
    user_menu_open: &UseStateHandle<Option<String>>,
    user_edit_admin: &UseStateHandle<bool>,
    user_edit_disabled: &UseStateHandle<bool>,
    user_edit_hidden: &UseStateHandle<bool>,
    user_edit_policy: &UseStateHandle<UserPolicy>,
    one_time_password: &UseStateHandle<Option<String>>,
    user_new_pw: &UseStateHandle<String>,
    user_confirm_pw: &UseStateHandle<String>,
    reload_tick: &UseStateHandle<u32>,
    save_server_config: &Callback<&'static str>,
    on_toast: &Callback<String>,
) -> Html {
    if let Some(u) = (**selected_user).clone() {
        let uid = u.id.clone();
        let ext = admin_cfg
            .user_policies
            .get(&uid)
            .cloned()
            .unwrap_or_default();
        let active_sub = (**user_detail_tab).clone();

        let upd_ext = |f: fn(&mut UserExtendedPolicy, bool)| {
            let admin_cfg = admin_cfg.clone();
            let uid = uid.clone();
            Callback::from(move |v: bool| {
                let mut next = (*admin_cfg).clone();
                let entry = next.user_policies.entry(uid.clone()).or_default();
                f(entry, v);
                admin_cfg.set(next);
            })
        };

        let on_save_user = {
            let auth = auth.clone();
            let uid = uid.clone();
            let is_admin = **user_edit_admin;
            let is_disabled = **user_edit_disabled;
            let is_hidden = **user_edit_hidden;
            let save_server_config = save_server_config.clone();
            let reload_tick = reload_tick.clone();
            let on_toast = on_toast.clone();
            Callback::from(move |e: SubmitEvent| {
                e.prevent_default();
                let auth = auth.clone();
                let uid = uid.clone();
                let save_server_config = save_server_config.clone();
                let reload_tick = reload_tick.clone();
                let on_toast = on_toast.clone();
                spawn_local(async move {
                    let body = json!({
                        "IsAdministrator": is_admin,
                        "IsDisabled": is_disabled,
                        "IsHidden": is_hidden
                    });
                    match api::post_empty(
                        &format!("/Users/{uid}/Policy"),
                        Some(&auth.token),
                        Some(&body),
                    )
                    .await
                    {
                        Ok(_) => {
                            save_server_config.emit("User profile & permissions saved");
                            reload_tick.set(*reload_tick + 1);
                        }
                        Err(err) => on_toast.emit(format!("Save failed: {err}")),
                    }
                });
            })
        };

        let on_save_access = {
            let auth = auth.clone();
            let uid = uid.clone();
            let edit = (**user_edit_policy).clone();
            let library_ids: Vec<String> = libraries.iter().map(|l| l.item_id.clone()).collect();
            let user_edit_policy = user_edit_policy.clone();
            let selected_user = selected_user.clone();
            let reload_tick = reload_tick.clone();
            let on_toast = on_toast.clone();
            Callback::from(move |_: MouseEvent| {
                let auth = auth.clone();
                let uid = uid.clone();
                let library_ids = library_ids.clone();
                let mut edit = edit.clone();
                edit.enabled_folders = retain_known_folders(&edit.enabled_folders, &library_ids);
                let body = policy_update_body(&edit);
                let user_edit_policy = user_edit_policy.clone();
                let selected_user = selected_user.clone();
                let reload_tick = reload_tick.clone();
                let on_toast = on_toast.clone();
                spawn_local(async move {
                    match api::post_empty(
                        &format!("/Users/{uid}/Policy"),
                        Some(&auth.token),
                        Some(&body),
                    )
                    .await
                    {
                        Ok(_) => {
                            // Re-fetch so the UI shows what the server stored.
                            if let Ok(fresh) =
                                api::get_json::<UserDto>(&format!("/Users/{uid}"), Some(&auth.token)).await
                            {
                                user_edit_policy.set(fresh.policy.clone());
                                selected_user.set(Some(fresh));
                            }
                            reload_tick.set(*reload_tick + 1);
                            on_toast.emit("Library access and parental control saved".to_string());
                        }
                        Err(err) => on_toast.emit(format!("Save failed: {err}")),
                    }
                });
            })
        };

        let on_save_user_pw = {
            let auth = auth.clone();
            let uid = uid.clone();
            let user_new_pw = user_new_pw.clone();
            let user_confirm_pw = user_confirm_pw.clone();
            let on_toast = on_toast.clone();
            Callback::from(move |e: SubmitEvent| {
                e.prevent_default();
                if *user_new_pw != *user_confirm_pw {
                    on_toast.emit("Passwords do not match".to_string());
                    return;
                }
                let auth = auth.clone();
                let uid = uid.clone();
                let pw = (*user_new_pw).clone();
                let user_new_pw = user_new_pw.clone();
                let user_confirm_pw = user_confirm_pw.clone();
                let on_toast = on_toast.clone();
                spawn_local(async move {
                    match api::post_empty(
                        &format!("/Users/{uid}/Password"),
                        Some(&auth.token),
                        Some(&json!({ "NewPw": pw, "ResetPassword": false })),
                    )
                    .await
                    {
                        Ok(_) => {
                            user_new_pw.set(String::new());
                            user_confirm_pw.set(String::new());
                            on_toast.emit("User password updated".to_string());
                        }
                        Err(err) => on_toast.emit(format!("Password update failed: {err}")),
                    }
                });
            })
        };

        let on_reset_pw = {
            let auth = auth.clone();
            let uid = uid.clone();
            let one_time_password = one_time_password.clone();
            let on_toast = on_toast.clone();
            Callback::from(move |_: MouseEvent| {
                let auth = auth.clone();
                let uid = uid.clone();
                let one_time_password = one_time_password.clone();
                let on_toast = on_toast.clone();
                spawn_local(async move {
                    match api::post_json::<Value>(
                        &format!("/Users/{uid}/Password"),
                        Some(&auth.token),
                        &json!({ "ResetPassword": true }),
                    )
                    .await
                    {
                        Ok(v) => match v["OneTimePassword"].as_str() {
                            Some(p) => one_time_password.set(Some(p.to_string())),
                            None => on_toast.emit("Password reset failed".to_string()),
                        },
                        Err(err) => on_toast.emit(format!("Password reset failed: {err}")),
                    }
                });
            })
        };

        let otp_dialog = shown_once_dialog(&ONE_TIME_PASSWORD_TEXT, one_time_password, on_toast);

        return html! {
            <div class="jf-admin-form-wrap">
                <h1 class="jf-admin-page-title">{&u.name}</h1>
                {otp_dialog}
                <div class="jf-admin-subtabs">
                    {
                        for [
                            ("profile", "Profile"),
                            ("access", "Access"),
                            ("parental", "Parental Control"),
                            ("password", "Password"),
                        ].iter().map(|(k, lbl)| {
                            let key = (*k).to_string();
                            let user_detail_tab = user_detail_tab.clone();
                            html! {
                                <button
                                    class={classes!("jf-admin-subtab", (active_sub == *k).then_some("active"))}
                                    onclick={Callback::from(move |_| user_detail_tab.set(key.clone()))}
                                >{*lbl}</button>
                            }
                        })
                    }
                </div>

                {
                    match active_sub.as_str() {
                        "password" => html! {
                            <form class="jf-settings-form" onsubmit={on_save_user_pw}>
                                <div class="jf-field">
                                    <label>{"New password"}</label>
                                    <input
                                        type="password"
                                        class="jf-input"
                                        value={(**user_new_pw).clone()}
                                        oninput={Callback::from({
                                            let user_new_pw = user_new_pw.clone();
                                            move |e: InputEvent| {
                                                let i: HtmlInputElement = e.target_unchecked_into();
                                                user_new_pw.set(i.value());
                                            }
                                        })}
                                    />
                                </div>
                                <div class="jf-field">
                                    <label>{"New password confirm"}</label>
                                    <input
                                        type="password"
                                        class="jf-input"
                                        value={(**user_confirm_pw).clone()}
                                        oninput={Callback::from({
                                            let user_confirm_pw = user_confirm_pw.clone();
                                            move |e: InputEvent| {
                                                let i: HtmlInputElement = e.target_unchecked_into();
                                                user_confirm_pw.set(i.value());
                                            }
                                        })}
                                    />
                                </div>
                                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save Password"}</button>
                                <button type="button" class="jf-btn jf-btn-secondary" onclick={on_reset_pw}>{"Reset password"}</button>
                                <div class="jf-field-help">{"Generates a one-time password and signs the user out of other devices."}</div>
                            </form>
                        },
                        "access" => {
                            let edit = (**user_edit_policy).clone();
                            let enabled: Vec<String> = edit
                                .enabled_folders
                                .iter()
                                .map(|f| normalize_library_id(f))
                                .collect();
                            html! {
                                <div class="jf-settings-form">
                                    <h2 class="jf-settings-section-title">{"Library Access"}</h2>
                                    <div class="jf-field-help">{"Administrators can always see every library."}</div>
                                    <div class="jf-admin-card">
                                        {admin_check("Enable access to all libraries", edit.enable_all_folders, None, Callback::from({
                                            let user_edit_policy = user_edit_policy.clone();
                                            move |v: bool| {
                                                let mut next = (*user_edit_policy).clone();
                                                next.enable_all_folders = v;
                                                user_edit_policy.set(next);
                                            }
                                        }))}
                                        {
                                            for libraries.iter().map(|l| {
                                                let lib_id = normalize_library_id(&l.item_id);
                                                let checked = edit.enable_all_folders || enabled.contains(&lib_id);
                                                let user_edit_policy = user_edit_policy.clone();
                                                let current = enabled.clone();
                                                admin_check_disabled(&l.name, checked, edit.enable_all_folders, Callback::from(move |v: bool| {
                                                    let mut next = (*user_edit_policy).clone();
                                                    let mut ids = current.clone();
                                                    ids.retain(|i| *i != lib_id);
                                                    if v {
                                                        ids.push(lib_id.clone());
                                                    }
                                                    next.enabled_folders = ids;
                                                    user_edit_policy.set(next);
                                                }))
                                            })
                                        }
                                    </div>
                                    <button type="button" class="jf-btn jf-btn-primary jf-save-full" onclick={on_save_access.clone()}>{"Save"}</button>
                                </div>
                            }
                        },
                        "parental" => {
                            let rating = user_edit_policy.max_parental_rating;
                            let mut options: Vec<(String, String)> = PARENTAL_RATINGS
                                .iter()
                                .map(|(v, l)| ((*v).to_string(), (*l).to_string()))
                                .collect();
                            if let Some(n) = rating {
                                if !PARENTAL_RATINGS.iter().any(|(v, _)| *v == n.to_string()) {
                                    options.push((n.to_string(), format!("Custom ({n})")));
                                }
                            }
                            let opts: Vec<(&str, &str)> =
                                options.iter().map(|(v, l)| (v.as_str(), l.as_str())).collect();
                            html! {
                                <div class="jf-settings-form">
                                    <h2 class="jf-settings-section-title">{"Parental Control"}</h2>
                                    <div class="jf-field-help">{"Administrators can always see every library."}</div>
                                    {admin_select(
                                        "Maximum allowed parental rating",
                                        &rating.map(|n| n.to_string()).unwrap_or_else(|| "Unrestricted".to_string()),
                                        &opts,
                                        Some(PARENTAL_RATING_HELP),
                                        Callback::from({
                                            let user_edit_policy = user_edit_policy.clone();
                                            move |v: String| {
                                                let mut next = (*user_edit_policy).clone();
                                                next.max_parental_rating = v.parse::<i32>().ok();
                                                user_edit_policy.set(next);
                                            }
                                        }),
                                    )}
                                    <button type="button" class="jf-btn jf-btn-primary jf-save-full" onclick={on_save_access.clone()}>{"Save"}</button>
                                </div>
                            }
                        },
                        _ => html! {
                            <form class="jf-settings-form" onsubmit={on_save_user}>
                                <div class="jf-field">
                                    <label>{"Name"}</label>
                                    <input class="jf-input" value={u.name.clone()} readonly=true />
                                    <div class="jf-field-help">{"Usernames can contain letters, numbers, spaces, and standard symbols."}</div>
                                </div>

                                {admin_check("Allow remote connections to this server", ext.allow_remote_connections, Some("If unchecked, all remote connections will be blocked."), upd_ext(|p, v| p.allow_remote_connections = v))}
                                {admin_check("Allow this user to manage the server", **user_edit_admin, None, Callback::from({
                                    let user_edit_admin = user_edit_admin.clone();
                                    move |v: bool| user_edit_admin.set(v)
                                }))}
                                {admin_check("Allow this user to manage collections", ext.allow_manage_collections, None, upd_ext(|p, v| p.allow_manage_collections = v))}
                                {admin_check("Allow this user to edit subtitles", ext.allow_edit_subtitles, None, upd_ext(|p, v| p.allow_edit_subtitles = v))}

                                <h2 class="jf-settings-section-title">{"Feature access"}</h2>
                                <div class="jf-admin-card">
                                    {admin_check("Allow Live TV access", ext.allow_live_tv, None, upd_ext(|p, v| p.allow_live_tv = v))}
                                    {admin_check("Allow Live TV recording management", ext.allow_live_tv_recording, None, upd_ext(|p, v| p.allow_live_tv_recording = v))}
                                </div>

                                <h2 class="jf-settings-section-title">{"Media playback"}</h2>
                                <div class="jf-admin-card">
                                    {admin_check("Allow media playback", ext.allow_media_playback, None, upd_ext(|p, v| p.allow_media_playback = v))}
                                    {admin_check("Allow audio playback that requires transcoding", ext.allow_audio_transcoding, None, upd_ext(|p, v| p.allow_audio_transcoding = v))}
                                    {admin_check("Allow video playback that requires transcoding", ext.allow_video_transcoding, None, upd_ext(|p, v| p.allow_video_transcoding = v))}
                                    {admin_check("Allow video playback that requires conversion without re-encoding", ext.allow_remuxing, None, upd_ext(|p, v| p.allow_remuxing = v))}
                                    {admin_check("Force transcoding of remote media sources such as Live TV", ext.force_remote_transcoding, None, upd_ext(|p, v| p.force_remote_transcoding = v))}
                                </div>

                                <div class="jf-field">
                                    <label>{"Internet streaming bitrate limit (Mbps)"}</label>
                                    <input
                                        class="jf-input"
                                        value={ext.bitrate_limit_mbps.clone()}
                                        oninput={Callback::from({
                                            let admin_cfg = admin_cfg.clone();
                                            let uid = uid.clone();
                                            move |e: InputEvent| {
                                                let i: HtmlInputElement = e.target_unchecked_into();
                                                let mut next = (*admin_cfg).clone();
                                                next.user_policies.entry(uid.clone()).or_default().bitrate_limit_mbps = i.value();
                                                admin_cfg.set(next);
                                            }
                                        })}
                                    />
                                    <div class="jf-field-help">{"An optional per-stream bitrate limit for all out of network devices."}</div>
                                </div>

                                {admin_select(
                                    "SyncPlay access",
                                    &ext.syncplay_access,
                                    &[
                                        ("CreateAndJoinGroups", "Allow user to create and join groups"),
                                        ("JoinGroups", "Allow user to join groups"),
                                        ("None", "None"),
                                    ],
                                    Some("The SyncPlay feature enables to sync playback with other devices."),
                                    Callback::from({
                                        let admin_cfg = admin_cfg.clone();
                                        let uid = uid.clone();
                                        move |v: String| {
                                            let mut next = (*admin_cfg).clone();
                                            next.user_policies.entry(uid.clone()).or_default().syncplay_access = v;
                                            admin_cfg.set(next);
                                        }
                                    }),
                                )}

                                <h2 class="jf-settings-section-title">{"Allow media deletion from"}</h2>
                                <div class="jf-admin-card">
                                    {admin_check("All libraries", ext.allow_delete_all, None, upd_ext(|p, v| p.allow_delete_all = v))}
                                    {
                                        for libraries.iter().map(|l| admin_check(&l.name, ext.allow_delete_all, None, Callback::noop()))
                                    }
                                </div>

                                <h2 class="jf-settings-section-title">{"Remote Control"}</h2>
                                <div class="jf-admin-card">
                                    {admin_check("Allow remote control of other users", ext.allow_remote_control_users, None, upd_ext(|p, v| p.allow_remote_control_users = v))}
                                    {admin_check("Allow remote control of shared devices", ext.allow_remote_control_shared, None, upd_ext(|p, v| p.allow_remote_control_shared = v))}
                                </div>

                                <h2 class="jf-settings-section-title">{"Other"}</h2>
                                {admin_check("Allow media downloads", ext.allow_downloads, Some("Users can download media and store it on their devices."), upd_ext(|p, v| p.allow_downloads = v))}
                                {admin_check("Disable this user", **user_edit_disabled, Some("The server will not allow any connections from this user."), Callback::from({
                                    let user_edit_disabled = user_edit_disabled.clone();
                                    move |v: bool| user_edit_disabled.set(v)
                                }))}
                                {admin_check("Hide this user from login screens", **user_edit_hidden, Some("Useful for private or hidden administrator accounts."), Callback::from({
                                    let user_edit_hidden = user_edit_hidden.clone();
                                    move |v: bool| user_edit_hidden.set(v)
                                }))}

                                <div class="jf-field">
                                    <label>{"Failed login tries before user is locked out"}</label>
                                    <input
                                        class="jf-input"
                                        value={ext.max_failed_logins.clone()}
                                        oninput={Callback::from({
                                            let admin_cfg = admin_cfg.clone();
                                            let uid = uid.clone();
                                            move |e: InputEvent| {
                                                let i: HtmlInputElement = e.target_unchecked_into();
                                                let mut next = (*admin_cfg).clone();
                                                next.user_policies.entry(uid.clone()).or_default().max_failed_logins = i.value();
                                                admin_cfg.set(next);
                                            }
                                        })}
                                    />
                                </div>
                                <div class="jf-field">
                                    <label>{"Maximum number of simultaneous user sessions"}</label>
                                    <input
                                        class="jf-input"
                                        value={ext.max_sessions.clone()}
                                        oninput={Callback::from({
                                            let admin_cfg = admin_cfg.clone();
                                            let uid = uid.clone();
                                            move |e: InputEvent| {
                                                let i: HtmlInputElement = e.target_unchecked_into();
                                                let mut next = (*admin_cfg).clone();
                                                next.user_policies.entry(uid.clone()).or_default().max_sessions = i.value();
                                                admin_cfg.set(next);
                                            }
                                        })}
                                    />
                                </div>

                                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
                                <button
                                    type="button"
                                    class="jf-btn jf-btn-ghost jf-save-full"
                                    style="margin-top:4px;"
                                    onclick={Callback::from({
                                        let selected_user = selected_user.clone();
                                        move |_| selected_user.set(None)
                                    })}
                                >{"Cancel"}</button>
                            </form>
                        }
                    }
                }
            </div>
        };
    }

    let on_create_user = {
        let auth = auth.clone();
        let new_user = new_user.clone();
        let new_pass = new_pass.clone();
        let show_add_user = show_add_user.clone();
        let reload_tick = reload_tick.clone();
        let on_toast = on_toast.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let auth = auth.clone();
            let u = (*new_user).clone();
            let p = (*new_pass).clone();
            let new_user = new_user.clone();
            let new_pass = new_pass.clone();
            let show_add_user = show_add_user.clone();
            let reload_tick = reload_tick.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                match api::post_json::<UserDto>(
                    "/Users/New",
                    Some(&auth.token),
                    &json!({ "Name": u, "Password": p }),
                )
                .await
                {
                    Ok(_) => {
                        new_user.set(String::new());
                        new_pass.set(String::new());
                        show_add_user.set(false);
                        reload_tick.set(*reload_tick + 1);
                        on_toast.emit("User created".to_string());
                    }
                    Err(err) => on_toast.emit(format!("Create user failed: {err}")),
                }
            });
        })
    };

    html! {
        <div>
            <div class="jf-admin-header-row">
                <h1 class="jf-admin-page-title">{"Users"}</h1>
                <button
                    class="jf-circle-plus-btn"
                    title="Add User"
                    onclick={Callback::from({
                        let show_add_user = show_add_user.clone();
                        move |_| show_add_user.set(!*show_add_user)
                    })}
                >{"+"}</button>
            </div>

            {
                if **show_add_user {
                    html! {
                        <form class="jf-admin-card jf-inline-form" style="margin-bottom:20px;" onsubmit={on_create_user}>
                            <input
                                class="jf-input"
                                style="max-width:220px;"
                                placeholder="Username"
                                value={(**new_user).clone()}
                                oninput={Callback::from({
                                    let new_user = new_user.clone();
                                    move |e: InputEvent| {
                                        let i: HtmlInputElement = e.target_unchecked_into();
                                        new_user.set(i.value());
                                    }
                                })}
                            />
                            <input
                                type="password"
                                class="jf-input"
                                style="max-width:220px;"
                                placeholder="Password"
                                value={(**new_pass).clone()}
                                oninput={Callback::from({
                                    let new_pass = new_pass.clone();
                                    move |e: InputEvent| {
                                        let i: HtmlInputElement = e.target_unchecked_into();
                                        new_pass.set(i.value());
                                    }
                                })}
                            />
                            <button class="jf-btn jf-btn-primary" type="submit">{"Create"}</button>
                            <button
                                type="button"
                                class="jf-btn jf-btn-ghost"
                                onclick={Callback::from({
                                    let show_add_user = show_add_user.clone();
                                    move |_| show_add_user.set(false)
                                })}
                            >{"Cancel"}</button>
                        </form>
                    }
                } else {
                    html! {}
                }
            }

            <div class="jf-admin-users-grid">
                {
                    for users.iter().map(|u| {
                        let u_open = u.clone();
                        let u_id = u.id.clone();
                        let is_menu = (**user_menu_open).as_deref() == Some(u.id.as_str());
                        let open_user = {
                            let selected_user = selected_user.clone();
                            let user_detail_tab = user_detail_tab.clone();
                            let user_edit_admin = user_edit_admin.clone();
                            let user_edit_disabled = user_edit_disabled.clone();
                            let user_edit_hidden = user_edit_hidden.clone();
                            let user_edit_policy = user_edit_policy.clone();
                            let user_menu_open = user_menu_open.clone();
                            Callback::from(move |_| {
                                user_edit_policy.set(u_open.policy.clone());
                                user_edit_admin.set(u_open.policy.is_administrator);
                                user_edit_disabled.set(u_open.policy.is_disabled);
                                user_edit_hidden.set(u_open.policy.is_hidden);
                                user_detail_tab.set("profile".to_string());
                                user_menu_open.set(None);
                                selected_user.set(Some(u_open.clone()));
                            })
                        };
                        let on_del_user = {
                            let auth = auth.clone();
                            let u_id = u_id.clone();
                            let user_menu_open = user_menu_open.clone();
                            let reload_tick = reload_tick.clone();
                            let on_toast = on_toast.clone();
                            Callback::from(move |e: MouseEvent| {
                                e.stop_propagation();
                                user_menu_open.set(None);
                                let auth = auth.clone();
                                let u_id = u_id.clone();
                                let reload_tick = reload_tick.clone();
                                let on_toast = on_toast.clone();
                                spawn_local(async move {
                                    match api::delete_empty(&format!("/Users/{u_id}"), Some(&auth.token)).await {
                                        Ok(_) => {
                                            reload_tick.set(*reload_tick + 1);
                                            on_toast.emit("User deleted".to_string());
                                        }
                                        Err(err) => on_toast.emit(format!("Delete failed: {err}")),
                                    }
                                });
                            })
                        };
                        html! {
                            <div class="jf-admin-user-card" onclick={open_user.clone()}>
                                <div class="jf-admin-user-avatar">
                                    {icons::person(64)}
                                </div>
                                <div class="jf-admin-user-foot">
                                    <div>
                                        <div class="jf-admin-user-name">{&u.name}</div>
                                        <div class="jf-admin-user-sub">
                                            {if u.policy.is_administrator { "Administrator" } else { "User" }}
                                        </div>
                                    </div>
                                    <div style="position:relative;">
                                        <button
                                            class="jf-icon-btn"
                                            title="More"
                                            onclick={Callback::from({
                                                let user_menu_open = user_menu_open.clone();
                                                let u_id = u.id.clone();
                                                move |e: MouseEvent| {
                                                    e.stop_propagation();
                                                    if (*user_menu_open).as_deref() == Some(u_id.as_str()) {
                                                        user_menu_open.set(None);
                                                    } else {
                                                        user_menu_open.set(Some(u_id.clone()));
                                                    }
                                                }
                                            })}
                                        >{icons::more_vert(18)}</button>
                                        {
                                            if is_menu {
                                                html! {
                                                    <div class="jf-user-menu" style="top:34px;right:0;min-width:140px;">
                                                        <button class="jf-menu-item" onclick={open_user}>
                                                            {icons::edit(16)}<span>{"Open"}</span>
                                                        </button>
                                                        {
                                                            if u.id != auth.user.id {
                                                                html! {
                                                                    <button class="jf-menu-item" onclick={on_del_user}>
                                                                        {icons::delete_icon(16)}<span>{"Delete"}</span>
                                                                    </button>
                                                                }
                                                            } else {
                                                                html! {}
                                                            }
                                                        }
                                                    </div>
                                                }
                                            } else {
                                                html! {}
                                            }
                                        }
                                    </div>
                                </div>
                            </div>
                        }
                    })
                }
            </div>
        </div>
    }
}

#[allow(clippy::too_many_arguments)]
fn render_libraries(
    auth: &SessionAuth,
    libraries: &[VirtualFolderDto],
    views: &[BaseItemDto],
    admin_cfg: &UseStateHandle<AdminConfig>,
    show_add_lib: &UseStateHandle<bool>,
    lib_name: &UseStateHandle<String>,
    lib_type: &UseStateHandle<String>,
    lib_path: &UseStateHandle<String>,
    editing_lib: &UseStateHandle<Option<VirtualFolderDto>>,
    lib_menu_open: &UseStateHandle<Option<String>>,
    new_folder_path: &UseStateHandle<String>,
    show_add_folder_input: &UseStateHandle<bool>,
    reload_tick: &UseStateHandle<u32>,
    on_scan_all: &Callback<MouseEvent>,
    save_server_config: &Callback<&'static str>,
    on_toast: &Callback<String>,
    on_libraries_changed: &Callback<()>,
) -> Html {
    let content_types: &[(&str, &str)] = &[
        ("", ""),
        ("movies", "Movies"),
        ("music", "Music"),
        ("tvshows", "Shows"),
        ("books", "Books"),
        ("homevideos", "Home Videos and Photos"),
        ("musicvideos", "Music Videos"),
        ("mixed", "Mixed Movies and Shows"),
    ];

    let on_add_lib = {
        let auth = auth.clone();
        let lib_name = lib_name.clone();
        let lib_type = lib_type.clone();
        let lib_path = lib_path.clone();
        let show_add_lib = show_add_lib.clone();
        let reload_tick = reload_tick.clone();
        let on_toast = on_toast.clone();
        let on_libraries_changed = on_libraries_changed.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let ctype = (*lib_type).clone();
            let name = lib_name.trim().to_string();
            let path = lib_path.trim().to_string();
            if ctype.is_empty() {
                on_toast.emit("Please select a content type".to_string());
                return;
            }
            if name.is_empty() {
                on_toast.emit("Please enter a display name".to_string());
                return;
            }
            let auth = auth.clone();
            let lib_name = lib_name.clone();
            let lib_type = lib_type.clone();
            let lib_path = lib_path.clone();
            let show_add_lib = show_add_lib.clone();
            let reload_tick = reload_tick.clone();
            let on_toast = on_toast.clone();
            let on_libraries_changed = on_libraries_changed.clone();
            spawn_local(async move {
                let url = format!(
                    "/Library/VirtualFolders?name={}&collectionType={}&refreshLibrary=true",
                    js_sys::encode_uri_component(&name),
                    js_sys::encode_uri_component(&ctype),
                );
                let path_infos = if path.is_empty() {
                    json!([])
                } else {
                    json!([{ "Path": path }])
                };
                match api::post_empty(
                    &url,
                    Some(&auth.token),
                    Some(&json!({ "LibraryOptions": { "PathInfos": path_infos } })),
                )
                .await
                {
                    Ok(_) => {
                        lib_name.set(String::new());
                        lib_type.set(String::new());
                        lib_path.set(String::new());
                        show_add_lib.set(false);
                        reload_tick.set(*reload_tick + 1);
                        on_libraries_changed.emit(());
                        on_toast.emit("Media library added & scanning".to_string());
                    }
                    Err(err) => on_toast.emit(format!("Add library failed: {err}")),
                }
            });
        })
    };

    html! {
        <div>
            <div class="jf-admin-action-row" style="margin-bottom:20px;">
                <button
                    class="jf-btn jf-btn-primary"
                    onclick={Callback::from({
                        let show_add_lib = show_add_lib.clone();
                        move |_| show_add_lib.set(true)
                    })}
                >{"+ Add Media Library"}</button>
                <button class="jf-btn jf-btn-outline" onclick={on_scan_all.clone()}>
                    {icons::refresh(16)}<span>{"Scan All Libraries"}</span>
                </button>
                <button
                    class="jf-btn jf-btn-outline"
                    onclick={Callback::from({
                        let auth = auth.clone();
                        let on_toast = on_toast.clone();
                        move |_| {
                            let auth = auth.clone();
                            let on_toast = on_toast.clone();
                            spawn_local(async move {
                                match api::post_empty(
                                    "/Library/VirtualFolders/RefreshMetadata?replaceAllMetadata=true&replaceAllImages=true",
                                    Some(&auth.token),
                                    None,
                                )
                                .await
                                {
                                    Ok(_) => on_toast.emit(
                                        "Metadata refresh & thumbnail generation started for all libraries"
                                            .to_string(),
                                    ),
                                    Err(err) => on_toast.emit(format!("Refresh failed: {err}")),
                                }
                            });
                        }
                    })}
                >
                    {icons::refresh(16)}<span>{"Refresh All Metadata"}</span>
                </button>
            </div>

            {
                if **show_add_lib {
                    html! {
                        <div class="jf-modal-backdrop" onclick={Callback::from({
                            let show_add_lib = show_add_lib.clone();
                            move |_| show_add_lib.set(false)
                        })}>
                            <form
                                class="jf-admin-lib-modal"
                                onclick={Callback::from(|e: MouseEvent| e.stop_propagation())}
                                onsubmit={on_add_lib}
                            >
                                <div class="jf-admin-lib-modal-head">
                                    <button
                                        type="button"
                                        class="jf-icon-btn"
                                        onclick={Callback::from({
                                            let show_add_lib = show_add_lib.clone();
                                            move |_| show_add_lib.set(false)
                                        })}
                                    >{icons::arrow_back(20)}</button>
                                    <span>{"Add Media Library"}</span>
                                </div>
                                <div class="jf-admin-lib-modal-body" style="min-height:280px;">
                                    <div class="jf-field">
                                        <label style="color:var(--accent);">{"Content type"}</label>
                                        <select
                                            class="jf-input"
                                            value={(**lib_type).clone()}
                                            onchange={Callback::from({
                                                let lib_type = lib_type.clone();
                                                let lib_name = lib_name.clone();
                                                move |e: Event| {
                                                    let s: HtmlSelectElement = e.target_unchecked_into();
                                                    let val = s.value();
                                                    let default_lbl = match val.as_str() {
                                                        "movies" => "Movies",
                                                        "music" => "Music",
                                                        "tvshows" => "Shows",
                                                        "books" => "Books",
                                                        "homevideos" => "Home Videos and Photos",
                                                        "musicvideos" => "Music Videos",
                                                        "mixed" => "Mixed Movies and Shows",
                                                        _ => "",
                                                    };
                                                    let prev_defaults = [
                                                        "", "Movies", "Music", "Shows", "Books",
                                                        "Home Videos and Photos", "Music Videos",
                                                        "Mixed Movies and Shows",
                                                    ];
                                                    if prev_defaults.contains(&lib_name.trim()) {
                                                        lib_name.set(default_lbl.to_string());
                                                    }
                                                    lib_type.set(val);
                                                }
                                            })}
                                        >
                                            {
                                                for content_types.iter().map(|(val, lbl)| html! {
                                                    <option value={(*val).to_string()} selected={**lib_type == *val}>{*lbl}</option>
                                                })
                                            }
                                        </select>
                                    </div>
                                    <div class="jf-field">
                                        <label>{"Display name"}</label>
                                        <input
                                            class="jf-input"
                                            placeholder="Display name"
                                            value={(**lib_name).clone()}
                                            oninput={Callback::from({
                                                let lib_name = lib_name.clone();
                                                move |e: InputEvent| {
                                                    let i: HtmlInputElement = e.target_unchecked_into();
                                                    lib_name.set(i.value());
                                                }
                                            })}
                                        />
                                    </div>
                                    <DirectoryChooser
                                        auth={auth.clone()}
                                        value={(**lib_path).clone()}
                                        on_change={Callback::from({
                                            let lib_path = lib_path.clone();
                                            move |v: String| lib_path.set(v)
                                        })}
                                    />
                                </div>
                                <div class="jf-admin-lib-modal-foot">
                                    <button type="submit" class="jf-btn jf-btn-primary" style="min-width:140px;justify-content:center;">{"OK"}</button>
                                </div>
                            </form>
                        </div>
                    }
                } else {
                    html! {}
                }
            }

            <div class="jf-admin-libs-grid">
                {
                    for libraries.iter().map(|lib| {
                        let lib_clone = lib.clone();
                        let name_key = lib.name.clone();
                        let is_menu = (**lib_menu_open).as_deref() == Some(lib.name.as_str());
                        let type_lbl = match lib.collection_type.as_deref() {
                            Some("tvshows") => "Shows",
                            Some("movies") => "Movies",
                            Some("music") => "Music",
                            Some("books") => "Books",
                            Some("homevideos") => "Home Videos and Photos",
                            Some("musicvideos") => "Music Videos",
                            _ => "Mixed Movies and Shows",
                        };
                        let matched_view = views.iter().find(|v| v.name == lib.name);
                        let image_token = auth.image_token.as_deref();
                        let bg_img = matched_view
                            .filter(|v| v.image_tags.contains_key("Primary"))
                            .map(|v| {
                                api::item_image_url_sized(
                                    v,
                                    "Primary",
                                    image_token,
                                    Some(480),
                                    None,
                                )
                            });
                        let open_modal = {
                            let editing_lib = editing_lib.clone();
                            let lib_menu_open = lib_menu_open.clone();
                            Callback::from(move |_| {
                                lib_menu_open.set(None);
                                editing_lib.set(Some(lib_clone.clone()));
                            })
                        };
                        let on_scan_lib = {
                            let auth = auth.clone();
                            let name_key = name_key.clone();
                            let item_id = lib.item_id.clone();
                            let lib_menu_open = lib_menu_open.clone();
                            let on_toast = on_toast.clone();
                            Callback::from(move |e: MouseEvent| {
                                // The card behind the menu opens "Manage library" on a click.
                                e.stop_propagation();
                                lib_menu_open.set(None);
                                let auth = auth.clone();
                                let name_key = name_key.clone();
                                let url = library_scan_url(&item_id);
                                let on_toast = on_toast.clone();
                                spawn_local(async move {
                                    match api::post_empty(&url, Some(&auth.token), None).await {
                                        Ok(_) => on_toast.emit(format!("Scanning {name_key}")),
                                        Err(err) => on_toast.emit(format!("Scan failed: {err}")),
                                    }
                                });
                            })
                        };
                        let on_refresh_meta_lib = {
                            let auth = auth.clone();
                            let name_key = name_key.clone();
                            let lib_menu_open = lib_menu_open.clone();
                            let on_toast = on_toast.clone();
                            Callback::from(move |e: MouseEvent| {
                                e.stop_propagation();
                                lib_menu_open.set(None);
                                let auth = auth.clone();
                                let name_key = name_key.clone();
                                let on_toast = on_toast.clone();
                                spawn_local(async move {
                                    let url = format!(
                                        "/Library/VirtualFolders/RefreshMetadata?name={}&replaceAllMetadata=true&replaceAllImages=true",
                                        js_sys::encode_uri_component(&name_key)
                                    );
                                    match api::post_empty(&url, Some(&auth.token), None).await {
                                        Ok(_) => on_toast.emit(format!(
                                            "Metadata refresh & thumbnail generation started for {name_key}"
                                        )),
                                        Err(err) => on_toast.emit(format!("Refresh failed: {err}")),
                                    }
                                });
                            })
                        };
                        let on_remove_lib = {
                            let auth = auth.clone();
                            let name_key = name_key.clone();
                            let lib_menu_open = lib_menu_open.clone();
                            let reload_tick = reload_tick.clone();
                            let on_toast = on_toast.clone();
                            let on_libraries_changed = on_libraries_changed.clone();
                            Callback::from(move |e: MouseEvent| {
                                e.stop_propagation();
                                lib_menu_open.set(None);
                                let auth = auth.clone();
                                let name_key = name_key.clone();
                                let reload_tick = reload_tick.clone();
                                let on_toast = on_toast.clone();
                                let on_libraries_changed = on_libraries_changed.clone();
                                spawn_local(async move {
                                    let url = format!(
                                        "/Library/VirtualFolders?name={}",
                                        js_sys::encode_uri_component(&name_key)
                                    );
                                    match api::delete_empty(&url, Some(&auth.token)).await {
                                        Ok(_) => {
                                            reload_tick.set(*reload_tick + 1);
                                            on_libraries_changed.emit(());
                                            on_toast.emit("Library removed".to_string());
                                        }
                                        Err(err) => on_toast.emit(format!("Remove failed: {err}")),
                                    }
                                });
                            })
                        };
                        html! {
                            <div class="jf-admin-lib-card" onclick={open_modal.clone()}>
                                <div class="jf-admin-lib-banner">
                                    {
                                        if let Some(src) = bg_img {
                                            html! {
                                                <>
                                                    <img src={src} alt={lib.name.clone()} />
                                                    <div class="jf-admin-lib-banner-overlay">
                                                        <span>{&lib.name}</span>
                                                    </div>
                                                </>
                                            }
                                        } else {
                                            html! {
                                                <span class="jf-lib-teal-icon">
                                                    {icons::library_icon(lib.collection_type.as_deref(), 48)}
                                                </span>
                                            }
                                        }
                                    }
                                </div>
                                <div class="jf-admin-lib-foot">
                                    <div>
                                        <div style="font-weight:500;font-size:14px;">{&lib.name}</div>
                                        <div style="font-size:12px;color:var(--text-muted);">{type_lbl}</div>
                                    </div>
                                    <div style="position:relative;">
                                        <button
                                            class="jf-icon-btn"
                                            title="More"
                                            onclick={Callback::from({
                                                let lib_menu_open = lib_menu_open.clone();
                                                let name_key = lib.name.clone();
                                                move |e: MouseEvent| {
                                                    e.stop_propagation();
                                                    if (*lib_menu_open).as_deref() == Some(name_key.as_str()) {
                                                        lib_menu_open.set(None);
                                                    } else {
                                                        lib_menu_open.set(Some(name_key.clone()));
                                                    }
                                                }
                                            })}
                                        >{icons::more_vert(18)}</button>
                                        {
                                            if is_menu {
                                                html! {
                                                    <div class="jf-user-menu" style="top:34px;right:0;min-width:190px;">
                                                        <button class="jf-menu-item" onclick={open_modal}>
                                                            {icons::settings(16)}<span>{"Manage library"}</span>
                                                        </button>
                                                        <button class="jf-menu-item" onclick={on_scan_lib}>
                                                            {icons::refresh(16)}<span>{"Scan library"}</span>
                                                        </button>
                                                        <button class="jf-menu-item" onclick={on_refresh_meta_lib}>
                                                            {icons::refresh(16)}<span>{"Refresh all metadata"}</span>
                                                        </button>
                                                        <button class="jf-menu-item" onclick={on_remove_lib}>
                                                            {icons::delete_icon(16)}<span>{"Remove"}</span>
                                                        </button>
                                                    </div>
                                                }
                                            } else {
                                                html! {}
                                            }
                                        }
                                    </div>
                                </div>
                            </div>
                        }
                    })
                }
            </div>

            {
                if let Some(lib) = (**editing_lib).clone() {
                    render_library_settings_modal(
                        auth,
                        &lib,
                        admin_cfg,
                        editing_lib,
                        new_folder_path,
                        show_add_folder_input,
                        reload_tick,
                        save_server_config,
                        on_toast,
                    )
                } else {
                    html! {}
                }
            }
        </div>
    }
}

#[allow(clippy::too_many_arguments)]
fn render_library_settings_modal(
    auth: &SessionAuth,
    lib: &VirtualFolderDto,
    admin_cfg: &UseStateHandle<AdminConfig>,
    editing_lib: &UseStateHandle<Option<VirtualFolderDto>>,
    new_folder_path: &UseStateHandle<String>,
    show_add_folder_input: &UseStateHandle<bool>,
    reload_tick: &UseStateHandle<u32>,
    save_server_config: &Callback<&'static str>,
    on_toast: &Callback<String>,
) -> Html {
    let lib_key = lib.name.clone();
    let cfg = admin_cfg
        .library_settings
        .get(&lib_key)
        .cloned()
        .unwrap_or_default();

    let upd_bool = |f: fn(&mut LibrarySettings, bool)| {
        let admin_cfg = admin_cfg.clone();
        let lib_key = lib_key.clone();
        Callback::from(move |v: bool| {
            let mut next = (*admin_cfg).clone();
            let entry = next.library_settings.entry(lib_key.clone()).or_default();
            f(entry, v);
            admin_cfg.set(next);
        })
    };
    let upd_str = |f: fn(&mut LibrarySettings, String)| {
        let admin_cfg = admin_cfg.clone();
        let lib_key = lib_key.clone();
        Callback::from(move |v: String| {
            let mut next = (*admin_cfg).clone();
            let entry = next.library_settings.entry(lib_key.clone()).or_default();
            f(entry, v);
            admin_cfg.set(next);
        })
    };

    let on_add_folder = {
        let auth = auth.clone();
        let lib_name = lib.name.clone();
        let new_folder_path = new_folder_path.clone();
        let show_add_folder_input = show_add_folder_input.clone();
        let editing_lib = editing_lib.clone();
        let reload_tick = reload_tick.clone();
        let on_toast = on_toast.clone();
        Callback::from(move |_| {
            let path = new_folder_path.trim().to_string();
            if path.is_empty() {
                return;
            }
            let auth = auth.clone();
            let lib_name = lib_name.clone();
            let new_folder_path = new_folder_path.clone();
            let show_add_folder_input = show_add_folder_input.clone();
            let editing_lib = editing_lib.clone();
            let reload_tick = reload_tick.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                match api::post_empty(
                    "/Library/VirtualFolders/Paths",
                    Some(&auth.token),
                    Some(&json!({ "Name": lib_name, "Path": path })),
                )
                .await
                {
                    Ok(_) => {
                        if let Some(mut cur) = (*editing_lib).clone() {
                            cur.locations.push(path);
                            editing_lib.set(Some(cur));
                        }
                        new_folder_path.set(String::new());
                        show_add_folder_input.set(false);
                        reload_tick.set(*reload_tick + 1);
                        on_toast.emit("Folder added".to_string());
                    }
                    Err(err) => on_toast.emit(format!("Add folder failed: {err}")),
                }
            });
        })
    };

    let on_ok = {
        let editing_lib = editing_lib.clone();
        let save_server_config = save_server_config.clone();
        Callback::from(move |_| {
            save_server_config.emit("Library settings saved");
            editing_lib.set(None);
        })
    };

    html! {
        <div class="jf-modal-backdrop" onclick={Callback::from({
            let editing_lib = editing_lib.clone();
            move |_| editing_lib.set(None)
        })}>
            <div class="jf-admin-lib-modal" onclick={Callback::from(|e: MouseEvent| e.stop_propagation())}>
                <div class="jf-admin-lib-modal-head">
                    <button class="jf-icon-btn" onclick={Callback::from({
                        let editing_lib = editing_lib.clone();
                        move |_| editing_lib.set(None)
                    })}>{icons::arrow_back(20)}</button>
                    <span>{&lib.name}</span>
                </div>

                <div class="jf-admin-lib-modal-body">
                    <div class="jf-admin-info-banner">
                        {"Changes to metadata or artwork downloading settings will only apply to new content added to your library. To apply the changes to existing titles, you'll need to refresh their metadata manually."}
                    </div>

                    <div class="jf-admin-header-row" style="margin-top:14px;">
                        <h2 class="jf-settings-section-title" style="margin:0;">{"Folders"}</h2>
                        <button
                            type="button"
                            class="jf-circle-plus-btn"
                            title="Add Folder"
                            onclick={Callback::from({
                                let show_add_folder_input = show_add_folder_input.clone();
                                move |_| show_add_folder_input.set(!*show_add_folder_input)
                            })}
                        >{"+"}</button>
                    </div>

                    {
                        if **show_add_folder_input {
                            html! {
                                <div style="margin:10px 0 14px;display:flex;flex-direction:column;gap:10px;">
                                    <DirectoryChooser
                                        auth={auth.clone()}
                                        value={(**new_folder_path).clone()}
                                        on_change={Callback::from({
                                            let new_folder_path = new_folder_path.clone();
                                            move |v: String| new_folder_path.set(v)
                                        })}
                                    />
                                    <div style="display:flex;justify-content:flex-end;">
                                        <button type="button" class="jf-btn jf-btn-primary" onclick={on_add_folder}>{"Add Selected Folder"}</button>
                                    </div>
                                </div>
                            }
                        } else {
                            html! {}
                        }
                    }

                    <div class="jf-lib-order-list" style="margin:10px 0 18px;">
                        {
                            for lib.locations.iter().map(|loc| {
                                let loc_rm = loc.clone();
                                let lib_name = lib.name.clone();
                                let auth = auth.clone();
                                let editing_lib = editing_lib.clone();
                                let reload_tick = reload_tick.clone();
                                let on_toast = on_toast.clone();
                                html! {
                                    <div class="jf-lib-order-row">
                                        <span>{loc}</span>
                                        <button
                                            type="button"
                                            class="jf-icon-btn"
                                            title="Remove folder"
                                            onclick={Callback::from(move |_| {
                                                let auth = auth.clone();
                                                let lib_name = lib_name.clone();
                                                let loc_rm = loc_rm.clone();
                                                let editing_lib = editing_lib.clone();
                                                let reload_tick = reload_tick.clone();
                                                let on_toast = on_toast.clone();
                                                spawn_local(async move {
                                                    let url = format!(
                                                        "/Library/VirtualFolders/Paths?name={}&path={}",
                                                        js_sys::encode_uri_component(&lib_name),
                                                        js_sys::encode_uri_component(&loc_rm)
                                                    );
                                                    match api::delete_empty(&url, Some(&auth.token)).await {
                                                        Ok(_) => {
                                                            if let Some(mut cur) = (*editing_lib).clone() {
                                                                cur.locations.retain(|l| l != &loc_rm);
                                                                editing_lib.set(Some(cur));
                                                            }
                                                            reload_tick.set(*reload_tick + 1);
                                                            on_toast.emit("Folder removed".to_string());
                                                        }
                                                        Err(err) => on_toast.emit(format!("Remove folder failed: {err}")),
                                                    }
                                                });
                                            })}
                                        >{"−"}</button>
                                    </div>
                                }
                            })
                        }
                    </div>

                    <h2 class="jf-settings-section-title">{"Library Settings"}</h2>
                    {admin_check("Enable the library", cfg.enabled, Some("Disabling the library will hide it from all user views."), upd_bool(|s, v| s.enabled = v))}
                    {admin_select(
                        "Preferred download language",
                        &cfg.preferred_download_language,
                        &[("", ""), ("en", "English"), ("hu", "Hungarian"), ("de", "German"), ("fr", "French")],
                        None,
                        upd_str(|s, v| s.preferred_download_language = v),
                    )}
                    {admin_select(
                        "Country/Region",
                        &cfg.country_region,
                        &[("", ""), ("US", "United States"), ("HU", "Hungary"), ("GB", "United Kingdom"), ("DE", "Germany")],
                        None,
                        upd_str(|s, v| s.country_region = v),
                    )}
                    {admin_check("Prefer embedded titles over filenames", cfg.prefer_embedded_titles, Some("Determine the display title to use when no internet metadata or local metadata is available."), upd_bool(|s, v| s.prefer_embedded_titles = v))}
                    {admin_select(
                        "Disable different types of embedded subtitles",
                        &cfg.disable_embedded_subtitles,
                        &[("Allow All", "Allow All"), ("Allow Text", "Allow Text"), ("Allow Image", "Allow Image"), ("Allow None", "Allow None")],
                        Some("Disable subtitles that are packaged within media containers. Requires a full library refresh."),
                        upd_str(|s, v| s.disable_embedded_subtitles = v),
                    )}
                    {admin_check("Enable real time monitoring", cfg.real_time_monitoring, Some("Changes to files will be processed immediately on supported file systems."), upd_bool(|s, v| s.real_time_monitoring = v))}
                    {admin_check("Automatically add to collection", cfg.auto_add_to_collection, Some("When at least 2 movies have the same collection name, they will be automatically added to the collection."), upd_bool(|s, v| s.auto_add_to_collection = v))}

                    <crate::library_providers::LibraryProviders
                        auth={auth.clone()}
                        library_id={lib.item_id.clone()}
                        on_toast={on_toast.clone()}
                    />

                    {admin_select(
                        "Automatically refresh metadata from the internet",
                        &cfg.auto_refresh_interval,
                        &[("Never", "Never"), ("Every 30 days", "Every 30 days"), ("Every 60 days", "Every 60 days"), ("Every 90 days", "Every 90 days")],
                        Some("Enabling this option may result in significantly longer library scans."),
                        upd_str(|s, v| s.auto_refresh_interval = v),
                    )}

                    <h3 class="jf-settings-subtitle">{"Metadata savers"}</h3>
                    <div class="jf-admin-card">
                        {admin_check("Nfo", cfg.save_nfo, None, upd_bool(|s, v| s.save_nfo = v))}
                    </div>

                    <h3 class="jf-settings-subtitle">{"Similar item providers"}</h3>
                    <div class="jf-lib-order-list">
                        {
                            for cfg.similar_providers.iter().enumerate().map(|(idx, prov)| {
                                let admin_cfg_t = admin_cfg.clone();
                                let lk = lib_key.clone();
                                html! {
                                    <div class="jf-lib-order-row">
                                        {admin_check(&prov.name, prov.enabled, None, Callback::from(move |v: bool| {
                                            let mut next = (*admin_cfg_t).clone();
                                            let entry = next.library_settings.entry(lk.clone()).or_default();
                                            if let Some(p) = entry.similar_providers.get_mut(idx) {
                                                p.enabled = v;
                                            }
                                            admin_cfg_t.set(next);
                                        }))}
                                    </div>
                                }
                            })
                        }
                    </div>

                    {admin_check("Save artwork into media folders", cfg.save_artwork_into_media_folders, Some("Saving artwork into media folders will put them in a place where they can be easily edited."), upd_bool(|s, v| s.save_artwork_into_media_folders = v))}

                    <h2 class="jf-settings-section-title">{"Trickplay"}</h2>
                    <crate::trickplay_settings::LibraryTrickplay
                        auth={auth.clone()}
                        library_id={lib.item_id.clone()}
                        on_toast={on_toast.clone()}
                    />

                    <h2 class="jf-settings-section-title">{"Chapter Images"}</h2>
                    {admin_check("Enable chapter image extraction", cfg.enable_chapter_images, Some("Extracting chapter images will allow clients to display graphical scene selection menus."), upd_bool(|s, v| s.enable_chapter_images = v))}
                    {admin_check("Extract chapter images during the library scan", cfg.extract_chapter_images_during_scan, None, upd_bool(|s, v| s.extract_chapter_images_during_scan = v))}

                    <h2 class="jf-settings-section-title">{"Subtitle Downloads"}</h2>
                    {admin_check("Save subtitles into media folders", cfg.save_subtitles_into_media_folders, Some("Storing subtitles next to video files will allow them to be more easily managed."), upd_bool(|s, v| s.save_subtitles_into_media_folders = v))}
                </div>

                <div class="jf-admin-lib-modal-foot">
                    <button type="button" class="jf-btn jf-btn-primary" style="min-width:140px;justify-content:center;" onclick={on_ok}>{"OK"}</button>
                </div>
            </div>
        </div>
    }
}

fn render_libraries_display(
    admin_cfg: &UseStateHandle<AdminConfig>,
    save_server_config: &Callback<&'static str>,
) -> Html {
    let ac = (**admin_cfg).clone();
    let on_submit = {
        let save_server_config = save_server_config.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            save_server_config.emit("Library display settings saved");
        })
    };
    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={on_submit}>
                <h2 class="jf-settings-section-title">{"Display"}</h2>
                {admin_select(
                    "Date added behavior for new content",
                    &ac.date_added_behavior,
                    &[
                        ("Use file creation date", "Use file creation date"),
                        ("Use date scanned into the library", "Use date scanned into the library"),
                    ],
                    Some("If a metadata value is present, it will always be used before either of these options."),
                    Callback::from({
                        let admin_cfg = admin_cfg.clone();
                        move |v: String| {
                            let mut next = (*admin_cfg).clone();
                            next.date_added_behavior = v;
                            admin_cfg.set(next);
                        }
                    }),
                )}
                {admin_check("Display a folder view to show plain media folders", ac.display_folder_view, Some("Display folders alongside your other media libraries."), Callback::from({
                    let admin_cfg = admin_cfg.clone();
                    move |v: bool| {
                        let mut next = (*admin_cfg).clone();
                        next.display_folder_view = v;
                        admin_cfg.set(next);
                    }
                }))}
                {admin_check("Display specials within seasons they aired in", ac.display_specials_within_seasons, None, Callback::from({
                    let admin_cfg = admin_cfg.clone();
                    move |v: bool| {
                        let mut next = (*admin_cfg).clone();
                        next.display_specials_within_seasons = v;
                        admin_cfg.set(next);
                    }
                }))}
                {admin_check("Group movies into collections", ac.group_movies_into_collections, Some("Movies in a collection will be displayed as one grouped item when displaying movie lists."), Callback::from({
                    let admin_cfg = admin_cfg.clone();
                    move |v: bool| {
                        let mut next = (*admin_cfg).clone();
                        next.group_movies_into_collections = v;
                        admin_cfg.set(next);
                    }
                }))}
                {admin_check("Group shows into collections", ac.group_shows_into_collections, Some("Shows in a collection will be displayed as one grouped item when displaying show lists."), Callback::from({
                    let admin_cfg = admin_cfg.clone();
                    move |v: bool| {
                        let mut next = (*admin_cfg).clone();
                        next.group_shows_into_collections = v;
                        admin_cfg.set(next);
                    }
                }))}
                {admin_check("Enable external content in suggestions", ac.enable_external_content_in_suggestions, Some("Allow internet trailers and live TV programs to be included within suggested content."), Callback::from({
                    let admin_cfg = admin_cfg.clone();
                    move |v: bool| {
                        let mut next = (*admin_cfg).clone();
                        next.enable_external_content_in_suggestions = v;
                        admin_cfg.set(next);
                    }
                }))}
                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
            </form>
        </div>
    }
}

fn render_libraries_metadata(
    general: &UseStateHandle<ServerGeneralState>,
    admin_cfg: &UseStateHandle<AdminConfig>,
    save_server_config: &Callback<&'static str>,
) -> Html {
    let g = (**general).clone();
    let ac = (**admin_cfg).clone();
    let on_submit = {
        let save_server_config = save_server_config.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            save_server_config.emit("Metadata settings saved");
        })
    };
    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={on_submit}>
                <h2 class="jf-settings-section-title">{"Preferred Metadata Language"}</h2>
                <div class="jf-field-help" style="margin-bottom:4px;">{"These are your defaults and can be customized on a per-library basis."}</div>
                {admin_select(
                    "Language",
                    &g.metadata_language,
                    &[("en", "English"), ("hu", "Hungarian"), ("de", "German"), ("fr", "French"), ("es", "Spanish")],
                    None,
                    Callback::from({
                        let general = general.clone();
                        move |v: String| {
                            let mut next = (*general).clone();
                            next.metadata_language = v;
                            general.set(next);
                        }
                    }),
                )}
                {admin_select(
                    "Country/Region",
                    &g.metadata_country,
                    &[("US", "United States"), ("HU", "Hungary"), ("GB", "United Kingdom"), ("DE", "Germany")],
                    None,
                    Callback::from({
                        let general = general.clone();
                        move |v: String| {
                            let mut next = (*general).clone();
                            next.metadata_country = v;
                            general.set(next);
                        }
                    }),
                )}

                <h2 class="jf-settings-section-title">{"Chapter Images"}</h2>
                <div class="jf-field">
                    <label>{"Interval"}</label>
                    <input
                        type="number"
                        class="jf-input"
                        value={ac.chapter_interval.to_string()}
                        oninput={Callback::from({
                            let admin_cfg = admin_cfg.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                if let Ok(v) = i.value().parse::<u32>() {
                                    let mut next = (*admin_cfg).clone();
                                    next.chapter_interval = v;
                                    admin_cfg.set(next);
                                }
                            }
                        })}
                    />
                    <div class="jf-field-help">{"The interval between dummy chapters in seconds. Set to 0 to disable dummy chapter generation."}</div>
                </div>
                {admin_select(
                    "Resolution",
                    &ac.chapter_resolution,
                    &[("Match Source", "Match Source"), ("1080p", "1080p"), ("720p", "720p"), ("480p", "480p")],
                    Some("The resolution of the extracted chapter images. Changing this will have no effect on existing dummy chapters."),
                    Callback::from({
                        let admin_cfg = admin_cfg.clone();
                        move |v: String| {
                            let mut next = (*admin_cfg).clone();
                            next.chapter_resolution = v;
                            admin_cfg.set(next);
                        }
                    }),
                )}
                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
            </form>
        </div>
    }
}

fn render_libraries_nfo(
    users: &[UserDto],
    admin_cfg: &UseStateHandle<AdminConfig>,
    save_server_config: &Callback<&'static str>,
) -> Html {
    let ac = (**admin_cfg).clone();
    let on_submit = {
        let save_server_config = save_server_config.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            save_server_config.emit("NFO settings saved");
        })
    };
    let mut user_opts: Vec<(String, String)> = vec![("None".into(), "None".into())];
    for u in users {
        user_opts.push((u.name.clone(), u.name.clone()));
    }
    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={on_submit}>
                <h2 class="jf-settings-section-title">{"NFO Settings"}</h2>
                <div class="jf-field-help" style="margin-bottom:4px;">{"To enable or disable NFO metadata, edit a library and find the 'Metadata savers' section."}</div>
                <div class="jf-field">
                    <label>{"Save user watch data to NFO files for"}</label>
                    <select
                        class="jf-input"
                        value={ac.nfo_user_watch_data.clone()}
                        onchange={Callback::from({
                            let admin_cfg = admin_cfg.clone();
                            move |e: Event| {
                                let s: HtmlSelectElement = e.target_unchecked_into();
                                let mut next = (*admin_cfg).clone();
                                next.nfo_user_watch_data = s.value();
                                admin_cfg.set(next);
                            }
                        })}
                    >
                        {
                            for user_opts.iter().map(|(val, lbl)| html! {
                                <option value={val.clone()} selected={*val == ac.nfo_user_watch_data}>{lbl}</option>
                            })
                        }
                    </select>
                    <div class="jf-field-help">{"Save watch data to NFO files for other applications to use."}</div>
                </div>
                {admin_check("Save image paths within NFO files", ac.nfo_save_image_paths, Some("This is recommended if you have image file names that don't conform to Kodi guidelines."), Callback::from({
                    let admin_cfg = admin_cfg.clone();
                    move |v: bool| {
                        let mut next = (*admin_cfg).clone();
                        next.nfo_save_image_paths = v;
                        admin_cfg.set(next);
                    }
                }))}
                {admin_check("Enable path substitution", ac.nfo_enable_path_substitution, Some("Enable path substitution of image paths using the server's path substitution settings."), Callback::from({
                    let admin_cfg = admin_cfg.clone();
                    move |v: bool| {
                        let mut next = (*admin_cfg).clone();
                        next.nfo_enable_path_substitution = v;
                        admin_cfg.set(next);
                    }
                }))}
                {admin_check("Copy extrafanart to extrathumbs field", ac.nfo_copy_extrafanart, Some("When downloading images they can be saved into both extrafanart and extrathumbs for maximum Kodi skin compatibility."), Callback::from({
                    let admin_cfg = admin_cfg.clone();
                    move |v: bool| {
                        let mut next = (*admin_cfg).clone();
                        next.nfo_copy_extrafanart = v;
                        admin_cfg.set(next);
                    }
                }))}
                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
            </form>
        </div>
    }
}

pub(crate) fn admin_text_field(
    label: &str,
    value: &str,
    help: Option<&str>,
    on_change: Callback<String>,
) -> Html {
    html! {
        <div class="jf-field">
            <label>{label}</label>
            <input
                class="jf-input"
                value={value.to_string()}
                oninput={Callback::from(move |e: InputEvent| {
                    let i: HtmlInputElement = e.target_unchecked_into();
                    on_change.emit(i.value());
                })}
            />
            {
                if let Some(h) = help {
                    html! { <div class="jf-field-help">{h}</div> }
                } else {
                    html! {}
                }
            }
        </div>
    }
}

pub(crate) fn admin_num_field(
    label: &str,
    value: u32,
    help: Option<&str>,
    on_change: Callback<u32>,
) -> Html {
    html! {
        <div class="jf-field">
            <label>{label}</label>
            <input
                type="number"
                class="jf-input"
                value={value.to_string()}
                oninput={Callback::from(move |e: InputEvent| {
                    let i: HtmlInputElement = e.target_unchecked_into();
                    if let Ok(n) = i.value().parse::<u32>() {
                        on_change.emit(n);
                    }
                })}
            />
            {
                if let Some(h) = help {
                    html! { <div class="jf-field-help">{h}</div> }
                } else {
                    html! {}
                }
            }
        </div>
    }
}

fn render_playback_transcoding(
    admin_cfg: &UseStateHandle<AdminConfig>,
    save_server_config: &Callback<&'static str>,
) -> Html {
    let ac = (**admin_cfg).clone();
    let on_submit = {
        let save_server_config = save_server_config.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            save_server_config.emit("Transcoding settings saved");
        })
    };
    let upd_s = |f: fn(&mut AdminConfig, String)| {
        let admin_cfg = admin_cfg.clone();
        Callback::from(move |v: String| {
            let mut next = (*admin_cfg).clone();
            f(&mut next, v);
            admin_cfg.set(next);
        })
    };
    let upd_b = |f: fn(&mut AdminConfig, bool)| {
        let admin_cfg = admin_cfg.clone();
        Callback::from(move |v: bool| {
            let mut next = (*admin_cfg).clone();
            f(&mut next, v);
            admin_cfg.set(next);
        })
    };
    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={on_submit}>
                <h2 class="jf-settings-section-title">{"Transcoding"}</h2>
                {admin_select(
                    "Hardware acceleration",
                    &ac.hwaccel,
                    &[
                        ("None", "None"),
                        ("Apple VideoToolbox", "Apple VideoToolbox"),
                        ("VAAPI", "Video Acceleration API (VAAPI)"),
                        ("NVENC", "Nvidia NVENC"),
                        ("QSV", "Intel QuickSync (QSV)"),
                        ("AMF", "AMD AMF"),
                    ],
                    Some("Hardware acceleration requires additional configuration."),
                    upd_s(|c, v| c.hwaccel = v),
                )}

                <h3 class="jf-settings-subtitle">{"Encoding format options"}</h3>
                <div class="jf-field-help">{"Select the video encoding that Jellyfin should transcode to. H264 encoding will always be enabled."}</div>
                {admin_check("Allow encoding in HEVC format", ac.allow_hevc_encoding, None, upd_b(|c, v| c.allow_hevc_encoding = v))}
                {admin_check("Allow encoding in AV1 format", ac.allow_av1_encoding, None, upd_b(|c, v| c.allow_av1_encoding = v))}

                {admin_select(
                    "Select the Tone-mapping algorithm to use",
                    &ac.tonemapping_algo,
                    &[("BT.2390", "BT.2390"), ("Clip", "Clip"), ("Linear", "Linear"), ("Gamma", "Gamma"), ("Reinhard", "Reinhard"), ("Hable", "Hable"), ("Mobius", "Mobius")],
                    Some("Tone mapping can be fine-tuned. The recommended value is BT.2390."),
                    upd_s(|c, v| c.tonemapping_algo = v),
                )}
                {admin_select(
                    "Tone-mapping range",
                    &ac.tonemapping_range,
                    &[("Auto", "Auto"), ("TV", "TV"), ("PC", "PC")],
                    Some("Select the output color range. Auto is the same as the input range."),
                    upd_s(|c, v| c.tonemapping_range = v),
                )}
                {admin_text_field("Tone-mapping desat", &ac.tonemapping_desat, Some("Apply desaturation for highlights that exceed this level of brightness. Recommended value is 0 (disable)."), upd_s(|c, v| c.tonemapping_desat = v))}
                {admin_text_field("Tone-mapping peak", &ac.tonemapping_peak, Some("Override the embedded metadata value for the input signal with this peak value instead. Default is 100 (1000nit)."), upd_s(|c, v| c.tonemapping_peak = v))}
                {admin_text_field("Tone-mapping param", &ac.tonemapping_param, Some("Tune the tone mapping algorithm. Generally leave it blank."), upd_s(|c, v| c.tonemapping_param = v))}

                {admin_select(
                    "Transcoding thread count",
                    &ac.transcoding_threads,
                    &[("Auto", "Auto"), ("1", "1"), ("2", "2"), ("4", "4"), ("8", "8"), ("16", "16")],
                    Some("Select the maximum number of threads to use when transcoding."),
                    upd_s(|c, v| c.transcoding_threads = v),
                )}
                {admin_text_field("FFmpeg path", &ac.ffmpeg_path, Some("Native libav libraries are statically/dynamically linked directly inside jf-server."), upd_s(|c, v| c.ffmpeg_path = v))}
                {admin_text_field("Transcode path", &ac.transcode_path, Some("Specify a custom path for the transcode files served to clients. Leave blank to use the server default."), upd_s(|c, v| c.transcode_path = v))}
                {admin_text_field("Fallback font folder path", &ac.fallback_font_path, None, upd_s(|c, v| c.fallback_font_path = v))}
                {admin_check("Enable fallback fonts", ac.enable_fallback_fonts, Some("Enable custom alternate fonts. This can avoid the problem of incorrect subtitle rendering."), upd_b(|c, v| c.enable_fallback_fonts = v))}
                {admin_check("Enable VBR audio encoding", ac.enable_vbr_audio, Some("Variable bitrate offers better quality to average bitrate ratio."), upd_b(|c, v| c.enable_vbr_audio = v))}
                {admin_text_field("Audio boost when downmixing", &ac.audio_boost_downmix, Some("Boost audio when downmixing. A value of one will preserve the original volume."), upd_s(|c, v| c.audio_boost_downmix = v))}
                {admin_select(
                    "Stereo Downmix Algorithm",
                    &ac.stereo_downmix_algo,
                    &[("None", "None"), ("Dave750", "Dave750"), ("NightmodeDialogue", "NightmodeDialogue"), ("RFC7845", "RFC7845"), ("AC-4", "AC-4")],
                    Some("Algorithm used to downmix multichannel audio to stereo."),
                    upd_s(|c, v| c.stereo_downmix_algo = v),
                )}
                {admin_select(
                    "Audio seek strategy",
                    &ac.audio_seek_strategy,
                    &[("TimestampAndAudio", "TimestampAndAudio"), ("AudioOnly", "AudioOnly"), ("None", "None")],
                    Some("The strategy to use when seeking in HLS streams."),
                    upd_s(|c, v| c.audio_seek_strategy = v),
                )}
                {admin_text_field("Max muxing queue size", &ac.max_muxing_queue_size, Some("Maximum number of packets that can be buffered while waiting for all streams to initialize. Recommended value is 2048."), upd_s(|c, v| c.max_muxing_queue_size = v))}
                {admin_select(
                    "Encoding preset",
                    &ac.encoding_preset,
                    &[("Auto", "Auto"), ("ultrafast", "ultrafast"), ("superfast", "superfast"), ("veryfast", "veryfast"), ("faster", "faster"), ("fast", "fast"), ("medium", "medium"), ("slow", "slow")],
                    Some("Pick a faster value to improve performance, or a slower value to improve quality."),
                    upd_s(|c, v| c.encoding_preset = v),
                )}
                {admin_text_field("H265 encoding CRF", &ac.h265_crf, None, upd_s(|c, v| c.h265_crf = v))}
                {admin_text_field("H264 encoding CRF", &ac.h264_crf, Some("The 'Constant Rate Factor' (CRF) is the default quality setting for software encoders. Default is 23 for x264 and 28 for x265."), upd_s(|c, v| c.h264_crf = v))}
                {admin_select(
                    "Deinterlacing method",
                    &ac.deinterlace_method,
                    &[("Yet Another Deinterlacing Filter (YADIF)", "Yet Another Deinterlacing Filter (YADIF)"), ("BWDIF", "Bob Weaver Deinterlacing Filter (BWDIF)")],
                    Some("Select the deinterlacing method to use when software transcoding interlaced content."),
                    upd_s(|c, v| c.deinterlace_method = v),
                )}
                {admin_check("Double the frame rate when deinterlacing", ac.deinterlace_double_rate, Some("This setting uses the field rate when deinterlacing, often referred to as bob deinterlacing."), upd_b(|c, v| c.deinterlace_double_rate = v))}
                {admin_check("Allow subtitle extraction on the fly", ac.allow_subtitle_extraction_on_fly, Some("Embedded subtitles can be extracted from videos and delivered to clients in plain text."), upd_b(|c, v| c.allow_subtitle_extraction_on_fly = v))}
                {admin_check("Throttle Transcodes", ac.throttle_transcodes, Some("When a transcode or remux gets far enough ahead from the current playback position, pause the process so it will consume fewer resources."), upd_b(|c, v| c.throttle_transcodes = v))}
                {admin_check("Delete segments", ac.delete_segments, Some("Delete old segments after they have been downloaded by the client."), upd_b(|c, v| c.delete_segments = v))}
                {admin_text_field("Throttle after", &ac.throttle_after, Some("Time in seconds after which the transcoder will be throttled."), upd_s(|c, v| c.throttle_after = v))}
                {admin_text_field("Time to keep segments", &ac.time_to_keep_segments, Some("Time in seconds for which segments should be kept after they are downloaded by the client."), upd_s(|c, v| c.time_to_keep_segments = v))}

                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
            </form>
        </div>
    }
}

fn render_playback_resume(
    admin_cfg: &UseStateHandle<AdminConfig>,
    save_server_config: &Callback<&'static str>,
) -> Html {
    let ac = (**admin_cfg).clone();
    let on_submit = {
        let save_server_config = save_server_config.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            save_server_config.emit("Resume settings saved");
        })
    };
    let upd_u = |f: fn(&mut AdminConfig, u32)| {
        let admin_cfg = admin_cfg.clone();
        Callback::from(move |v: u32| {
            let mut next = (*admin_cfg).clone();
            f(&mut next, v);
            admin_cfg.set(next);
        })
    };
    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={on_submit}>
                <h2 class="jf-settings-section-title">{"Resume"}</h2>
                {admin_num_field("Minimum resume percentage", ac.min_resume_pct, Some("Titles are assumed unplayed if stopped before this time."), upd_u(|c, v| c.min_resume_pct = v))}
                {admin_num_field("Maximum resume percentage", ac.max_resume_pct, Some("Titles are assumed fully played if stopped after this time."), upd_u(|c, v| c.max_resume_pct = v))}
                {admin_num_field("Minimum Audiobook resume in minutes", ac.min_audiobook_resume_mins, Some("Titles are assumed unplayed if stopped before this time."), upd_u(|c, v| c.min_audiobook_resume_mins = v))}
                {admin_num_field("Audiobook remaining minutes to resume", ac.audiobook_remaining_mins, Some("Titles are assumed fully played if stopped when the remaining duration is less than this value."), upd_u(|c, v| c.audiobook_remaining_mins = v))}
                {admin_num_field("Minimum resume duration", ac.min_resume_duration_secs, Some("The shortest video length in seconds that will save playback location and let you resume."), upd_u(|c, v| c.min_resume_duration_secs = v))}
                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
            </form>
        </div>
    }
}

fn render_playback_streaming(
    admin_cfg: &UseStateHandle<AdminConfig>,
    save_server_config: &Callback<&'static str>,
) -> Html {
    let ac = (**admin_cfg).clone();
    let on_submit = {
        let save_server_config = save_server_config.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            save_server_config.emit("Streaming settings saved");
        })
    };
    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={on_submit}>
                <h2 class="jf-settings-section-title">{"Streaming"}</h2>
                {admin_text_field(
                    "Internet streaming bitrate limit (Mbps)",
                    &ac.internet_bitrate_limit_mbps,
                    Some("An optional per-stream bitrate limit for all out of network devices. This is useful to prevent devices from requesting a higher bitrate than your internet connection can handle."),
                    Callback::from({
                        let admin_cfg = admin_cfg.clone();
                        move |v: String| {
                            let mut next = (*admin_cfg).clone();
                            next.internet_bitrate_limit_mbps = v;
                            admin_cfg.set(next);
                        }
                    }),
                )}
                <button type="submit" class="jf-btn jf-btn-primary jf-save-full">{"Save"}</button>
            </form>
        </div>
    }
}

#[allow(clippy::too_many_arguments)]
fn render_devices(
    auth: &SessionAuth,
    sessions: &[Value],
    admin_cfg: &UseStateHandle<AdminConfig>,
    editing_device: &UseStateHandle<Option<Value>>,
    editing_device_name: &UseStateHandle<String>,
    reload_tick: &UseStateHandle<u32>,
    save_server_config: &Callback<&'static str>,
    on_toast: &Callback<String>,
) -> Html {
    let total = sessions.len();
    let on_delete_all = {
        let auth = auth.clone();
        let ids: Vec<String> = sessions
            .iter()
            .filter_map(|s| s.get("DeviceId").and_then(|v| v.as_str()).map(String::from))
            .collect();
        let reload_tick = reload_tick.clone();
        let on_toast = on_toast.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let ids = ids.clone();
            let reload_tick = reload_tick.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                for id in ids {
                    let _ = api::delete_empty(
                        &format!("/Devices?id={}", js_sys::encode_uri_component(&id)),
                        Some(&auth.token),
                    )
                    .await;
                }
                reload_tick.set(*reload_tick + 1);
                on_toast.emit("Devices cleared".to_string());
            });
        })
    };

    html! {
        <div>
            <h1 class="jf-admin-page-title">{"Devices"}</h1>
            <div class="jf-admin-table-shell">
                <div class="jf-admin-table-toolbar">
                    <button class="jf-btn jf-btn-danger" onclick={on_delete_all}>
                        {icons::delete_icon(16)}<span>{"Delete All"}</span>
                    </button>
                </div>
                <table class="jf-table">
                    <thead>
                        <tr>
                            <th>{"Last active"}</th>
                            <th>{"Device"}</th>
                            <th>{"App name"}</th>
                            <th>{"User"}</th>
                            <th style="width:92px;"></th>
                        </tr>
                    </thead>
                    <tbody>
                        {
                            for sessions.iter().map(|s| {
                                let dev_id = s.get("DeviceId").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                let raw_dev = s.get("DeviceName").and_then(|v| v.as_str()).unwrap_or("Browser").to_string();
                                let dev_name = admin_cfg.device_names.get(&dev_id).cloned().unwrap_or(raw_dev);
                                let client = s.get("Client").and_then(|v| v.as_str()).unwrap_or("Jellyfin Web");
                                let ver = s.get("ApplicationVersion").and_then(|v| v.as_str()).unwrap_or("10.10.0");
                                let user = s.get("UserName").and_then(|v| v.as_str()).unwrap_or("—");
                                let last = s.get("LastActivityDate").and_then(|v| v.as_str()).unwrap_or("");
                                let short_last = last.get(..19).unwrap_or(last).replace('T', " ");
                                let s_edit = s.clone();
                                let dev_edit_name = dev_name.clone();
                                let editing_device = editing_device.clone();
                                let editing_device_name = editing_device_name.clone();
                                let auth_del = auth.clone();
                                let del_id = dev_id.clone();
                                let reload_del = reload_tick.clone();
                                let toast_del = on_toast.clone();
                                html! {
                                    <tr>
                                        <td>{if short_last.is_empty() { "Just now".to_string() } else { short_last }}</td>
                                        <td>
                                            <span style="display:inline-flex;align-items:center;gap:8px;">
                                                {icons::tv(16)}<span>{dev_name}</span>
                                            </span>
                                        </td>
                                        <td>{format!("{client} {ver}")}</td>
                                        <td>
                                            <span style="display:inline-flex;align-items:center;gap:8px;">
                                                <span class="jf-mini-avatar">{icons::person(14)}</span>
                                                <span>{user}</span>
                                            </span>
                                        </td>
                                        <td>
                                            <div style="display:inline-flex;gap:4px;">
                                                <button
                                                    class="jf-icon-btn"
                                                    title="Edit device"
                                                    onclick={Callback::from(move |_| {
                                                        editing_device_name.set(dev_edit_name.clone());
                                                        editing_device.set(Some(s_edit.clone()));
                                                    })}
                                                >{icons::edit(16)}</button>
                                                <button
                                                    class="jf-icon-btn"
                                                    style="color:#ef5350;"
                                                    title="Delete device"
                                                    onclick={Callback::from(move |_| {
                                                        let auth_del = auth_del.clone();
                                                        let del_id = del_id.clone();
                                                        let reload_del = reload_del.clone();
                                                        let toast_del = toast_del.clone();
                                                        spawn_local(async move {
                                                            let _ = api::delete_empty(
                                                                &format!("/Devices?id={}", js_sys::encode_uri_component(&del_id)),
                                                                Some(&auth_del.token),
                                                            ).await;
                                                            reload_del.set(*reload_del + 1);
                                                            toast_del.emit("Device deleted".to_string());
                                                        });
                                                    })}
                                                >{icons::delete_icon(16)}</button>
                                            </div>
                                        </td>
                                    </tr>
                                }
                            })
                        }
                    </tbody>
                </table>
                <div class="jf-table-pagination">
                    <span>{"Rows per page: 25"}</span>
                    <span>{format!("1-{total} of {total}")}</span>
                </div>
            </div>

            {
                if let Some(dev) = (**editing_device).clone() {
                    let dev_id = dev.get("DeviceId").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let last = dev.get("LastActivityDate").and_then(|v| v.as_str()).unwrap_or("Just now").to_string();
                    let app = format!(
                        "{} {}",
                        dev.get("Client").and_then(|v| v.as_str()).unwrap_or("Jellyfin Web"),
                        dev.get("ApplicationVersion").and_then(|v| v.as_str()).unwrap_or("10.10.0")
                    );
                    let user = dev.get("UserName").and_then(|v| v.as_str()).unwrap_or("—").to_string();
                    let on_save_dev = {
                        let admin_cfg = admin_cfg.clone();
                        let editing_device = editing_device.clone();
                        let editing_device_name = editing_device_name.clone();
                        let save_server_config = save_server_config.clone();
                        Callback::from(move |_| {
                            let mut next = (*admin_cfg).clone();
                            next.device_names.insert(dev_id.clone(), (*editing_device_name).clone());
                            admin_cfg.set(next);
                            save_server_config.emit("Device updated");
                            editing_device.set(None);
                        })
                    };
                    html! {
                        <div class="jf-modal-backdrop" onclick={Callback::from({
                            let editing_device = editing_device.clone();
                            move |_| editing_device.set(None)
                        })}>
                            <div class="jf-edit-device-modal" onclick={Callback::from(|e: MouseEvent| e.stop_propagation())}>
                                <h3 style="text-align:center;margin:0 0 18px;font-weight:500;">{"Edit"}</h3>
                                <div class="jf-field">
                                    <label>{"Last active"}</label>
                                    <input class="jf-input" value={last} disabled=true />
                                </div>
                                <div class="jf-field">
                                    <label>{"Device"}</label>
                                    <input
                                        class="jf-input"
                                        value={(**editing_device_name).clone()}
                                        oninput={Callback::from({
                                            let editing_device_name = editing_device_name.clone();
                                            move |e: InputEvent| {
                                                let i: HtmlInputElement = e.target_unchecked_into();
                                                editing_device_name.set(i.value());
                                            }
                                        })}
                                    />
                                </div>
                                <div class="jf-field">
                                    <label>{"App name"}</label>
                                    <input class="jf-input" value={app} disabled=true />
                                </div>
                                <div class="jf-field">
                                    <label>{"User"}</label>
                                    <input class="jf-input" value={user} disabled=true />
                                </div>
                                <div style="display:flex;justify-content:flex-end;gap:10px;margin-top:16px;">
                                    <button
                                        type="button"
                                        class="jf-btn jf-btn-primary"
                                        onclick={Callback::from({
                                            let editing_device = editing_device.clone();
                                            move |_| editing_device.set(None)
                                        })}
                                    >{"Cancel"}</button>
                                    <button type="button" class="jf-btn jf-btn-primary" onclick={on_save_dev}>{"Save"}</button>
                                </div>
                            </div>
                        </div>
                    }
                } else {
                    html! {}
                }
            }
        </div>
    }
}

fn render_activity(activity: &[Value], filter: &UseStateHandle<String>) -> Html {
    let cur_filter = (**filter).clone();
    let filtered: Vec<&Value> = activity
        .iter()
        .filter(|a| match cur_filter.as_str() {
            "User" => a.get("UserId").and_then(|v| v.as_str()).is_some(),
            "System" => a.get("UserId").and_then(|v| v.as_str()).is_none(),
            _ => true,
        })
        .collect();
    let total = filtered.len();
    html! {
        <div>
            <h1 class="jf-admin-page-title">{"Activity"}</h1>
            <div class="jf-admin-table-shell">
                <div class="jf-admin-table-toolbar">
                    <div class="jf-segmented-group">
                        {
                            for ["All", "User", "System"].iter().map(|opt| {
                                let o = (*opt).to_string();
                                let filter = filter.clone();
                                html! {
                                    <button
                                        class={classes!("jf-segmented-btn", (cur_filter == *opt).then_some("active"))}
                                        onclick={Callback::from(move |_| filter.set(o.clone()))}
                                    >{*opt}</button>
                                }
                            })
                        }
                    </div>
                </div>
                <table class="jf-table">
                    <thead>
                        <tr>
                            <th>{"Time"}</th>
                            <th>{"Level"}</th>
                            <th>{"User"}</th>
                            <th>{"Name"}</th>
                            <th>{"Overview"}</th>
                            <th>{"Type"}</th>
                        </tr>
                    </thead>
                    <tbody>
                        {
                            for filtered.iter().map(|a| {
                                let date = a.get("Date").and_then(|v| v.as_str()).unwrap_or("");
                                let short_date = date.get(..19).unwrap_or(date).replace('T', " ");
                                let level = a.get("Severity").and_then(|v| v.as_str()).unwrap_or("Information");
                                let name = a.get("Name").and_then(|v| v.as_str()).unwrap_or("—");
                                let overview = a.get("ShortOverview").and_then(|v| v.as_str()).unwrap_or("");
                                let etype = a.get("Type").and_then(|v| v.as_str()).unwrap_or("—");
                                html! {
                                    <tr>
                                        <td>{short_date}</td>
                                        <td><span class="jf-level-pill">{level}</span></td>
                                        <td><span class="jf-mini-avatar">{icons::person(14)}</span></td>
                                        <td>{name}</td>
                                        <td style="color:var(--text-muted);">{overview}</td>
                                        <td>{etype}</td>
                                    </tr>
                                }
                            })
                        }
                    </tbody>
                </table>
                <div class="jf-table-pagination">
                    <span>{"Rows per page: 25"}</span>
                    <span>{format!("1-{total} of {total}")}</span>
                </div>
            </div>
        </div>
    }
}

fn render_api_keys(
    auth: &SessionAuth,
    api_keys: &[Value],
    key_app: &UseStateHandle<String>,
    new_api_key: &UseStateHandle<Option<String>>,
    reload_tick: &UseStateHandle<u32>,
    on_toast: &Callback<String>,
) -> Html {
    let on_create = {
        let auth = auth.clone();
        let key_app = key_app.clone();
        let new_api_key = new_api_key.clone();
        let reload_tick = reload_tick.clone();
        let on_toast = on_toast.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let app = key_app.trim().to_string();
            if app.is_empty() {
                return;
            }
            let auth = auth.clone();
            let key_app = key_app.clone();
            let new_api_key = new_api_key.clone();
            let reload_tick = reload_tick.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                let url = format!("/Auth/Keys?app={}", js_sys::encode_uri_component(&app));
                // The response holds the full key, which the server does not keep.
                match api::post_json::<Value>(&url, Some(&auth.token), &json!({})).await {
                    Ok(v) => {
                        key_app.set(String::new());
                        reload_tick.set(*reload_tick + 1);
                        match v["AccessToken"].as_str() {
                            Some(key) => new_api_key.set(Some(key.to_string())),
                            None => on_toast.emit("API key created".to_string()),
                        }
                    }
                    Err(err) => on_toast.emit(format!("Create key failed: {err}")),
                }
            });
        })
    };

    html! {
        <div>
            <h1 class="jf-admin-page-title">{"API Keys"}</h1>
            {shown_once_dialog(&NEW_API_KEY_TEXT, new_api_key, on_toast)}
            <form class="jf-admin-card jf-inline-form" style="margin-bottom:18px;" onsubmit={on_create}>
                <input
                    class="jf-input"
                    style="max-width:260px;"
                    placeholder="App name (e.g. Sonarr)"
                    value={(**key_app).clone()}
                    oninput={Callback::from({
                        let key_app = key_app.clone();
                        move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            key_app.set(i.value());
                        }
                    })}
                />
                <button type="submit" class="jf-btn jf-btn-primary">{"Create Key"}</button>
            </form>
            <div class="jf-admin-card">
                <table class="jf-table">
                    <thead><tr><th>{"App"}</th><th>{"Access Token"}</th><th>{"Action"}</th></tr></thead>
                    <tbody>
                        { for api_keys.iter().map(|k| api_key_row(k, auth, reload_tick, on_toast)) }
                    </tbody>
                </table>
            </div>
        </div>
    }
}

/// Scans one library (by its `ItemId`) without refreshing its metadata, as upstream clients do.
fn library_scan_url(item_id: &str) -> String {
    format!(
        "/Items/{}/Refresh?Recursive=true&MetadataRefreshMode=Default&ImageRefreshMode=Default\
         &ReplaceAllMetadata=false&ReplaceAllImages=false",
        crate::router::encode_param(item_id)
    )
}

/// Where to revoke a listed key: by its numeric row id, since the listed value is masked.
fn api_key_revoke_url(key: &Value) -> Option<String> {
    let id = key.get("Id").and_then(Value::as_i64)?;
    Some(format!("/Auth/Keys/{id}"))
}

/// One row of the API key table; Revoke is disabled if the row has no numeric id.
fn api_key_row(
    key: &Value,
    auth: &SessionAuth,
    reload_tick: &UseStateHandle<u32>,
    on_toast: &Callback<String>,
) -> Html {
    let field = |name: &str| key.get(name).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let url = api_key_revoke_url(key);
    let revoke = {
        let url = url.clone();
        let auth = auth.clone();
        let reload_tick = reload_tick.clone();
        let on_toast = on_toast.clone();
        Callback::from(move |_: MouseEvent| {
            let Some(url) = url.clone() else {
                return;
            };
            let auth = auth.clone();
            let reload_tick = reload_tick.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                match api::delete_empty(&url, Some(&auth.token)).await {
                    Ok(()) => {
                        reload_tick.set(*reload_tick + 1);
                        on_toast.emit("API key revoked".to_string());
                    }
                    Err(err) => on_toast.emit(format!("Revoke failed: {err}")),
                }
            });
        })
    };
    html! {
        <tr>
            <td>{field("AppName")}</td>
            <td style="font-family:monospace;">{field("AccessToken")}</td>
            <td>
                <button class="jf-btn jf-btn-ghost" disabled={url.is_none()} onclick={revoke}>
                    {"Revoke"}
                </button>
            </td>
        </tr>
    }
}

const TICKS_PER_SECOND: i64 = 10_000_000;

fn format_task_timestamp(iso: &str) -> String {
    let trimmed = iso.trim();
    let Some((date, time_part)) = trimmed.split_once('T') else {
        return trimmed.to_string();
    };
    if date.len() < 10 || time_part.len() < 5 {
        return trimmed.to_string();
    }
    let hhmm = &time_part[..5];
    let is_utc = time_part.ends_with('Z')
        || time_part.ends_with('z')
        || time_part.ends_with("+00:00")
        || time_part.ends_with("-00:00");
    if is_utc {
        format!("{date} {hhmm} UTC")
    } else if let Some(pos) = time_part.rfind(['+', '-']) {
        if pos >= 5 {
            let offset = &time_part[pos..];
            format!("{date} {hhmm}{offset}")
        } else {
            format!("{date} {hhmm}")
        }
    } else {
        format!("{date} {hhmm}")
    }
}

fn format_task_schedule(task: &Value) -> Option<String> {
    let triggers = task.get("Triggers")?.as_array()?;
    let mut parts = Vec::new();
    for tr in triggers {
        match tr.get("Type").and_then(|v| v.as_str()).unwrap_or("") {
            "IntervalTrigger" => {
                if let Some(ticks) = tr.get("IntervalTicks").and_then(|v| v.as_i64())
                    && ticks > 0
                {
                    let secs = (ticks / TICKS_PER_SECOND).max(1);
                    let label = if secs % 3600 == 0 {
                        let hours = secs / 3600;
                        if hours == 1 {
                            "Every 1 hour".to_string()
                        } else {
                            format!("Every {hours} hours")
                        }
                    } else if secs % 60 == 0 {
                        let mins = secs / 60;
                        if mins == 1 {
                            "Every 1 minute".to_string()
                        } else {
                            format!("Every {mins} minutes")
                        }
                    } else {
                        format!("Every {secs}s")
                    };
                    parts.push(label);
                }
            }
            "DailyTrigger" => {
                let ticks = tr
                    .get("TimeOfDayTicks")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(3 * 3600 * TICKS_PER_SECOND);
                let total_mins = (ticks / (60 * TICKS_PER_SECOND)).clamp(0, 24 * 60 - 1);
                let hour = total_mins / 60;
                let min = total_mins % 60;
                parts.push(format!("Daily at {hour:02}:{min:02}"));
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn format_task_last_run(task: &Value) -> String {
    let Some(res) = task.get("LastExecutionResult").filter(|v| !v.is_null()) else {
        return "Last run: Never".to_string();
    };
    let status = res.get("Status").and_then(|v| v.as_str()).unwrap_or("Unknown");
    let ts_raw = res
        .get("EndTimeUtc")
        .or_else(|| res.get("StartTimeUtc"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let when = if ts_raw.is_empty() {
        "Unknown time".to_string()
    } else {
        format_task_timestamp(ts_raw)
    };
    let err = res
        .get("ErrorMessage")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (status, err) {
        ("Failed", Some(msg)) => format!("Last run: {when} · Failed: {msg}"),
        _ => format!("Last run: {when} · {status}"),
    }
}

fn format_task_next_run(task: &Value) -> String {
    if task.get("State").and_then(|v| v.as_str()) == Some("Running") {
        return match task
            .get("CurrentProgressPercentage")
            .and_then(|v| v.as_f64())
        {
            Some(pct) => format!("Running ({pct:.0}%)"),
            None => "Running".to_string(),
        };
    }
    match task.get("NextRunTimeUtc").and_then(|v| v.as_str()) {
        Some(ts) if !ts.is_empty() => format!("Next run: {}", format_task_timestamp(ts)),
        _ => "Next run: Not scheduled".to_string(),
    }
}

fn task_status_class(task: &Value) -> &'static str {
    if task.get("State").and_then(|v| v.as_str()) == Some("Running") {
        return "jf-task-status-running";
    }
    match task
        .get("LastExecutionResult")
        .and_then(|r| r.get("Status"))
        .and_then(|v| v.as_str())
    {
        Some("Completed") => "jf-task-status-completed",
        Some("Failed") => "jf-task-status-failed",
        Some("Cancelled") => "jf-task-status-cancelled",
        _ => "jf-task-status-idle",
    }
}

fn render_tasks(
    auth: &SessionAuth,
    tasks: &[Value],
    reload_tick: &UseStateHandle<u32>,
    on_toast: &Callback<String>,
) -> Html {
    let mut categories: Vec<String> = Vec::new();
    for t in tasks {
        let cat = t
            .get("Category")
            .and_then(|v| v.as_str())
            .unwrap_or("Library")
            .to_string();
        if !categories.contains(&cat) {
            categories.push(cat);
        }
    }

    html! {
        <div class="jf-admin-form-wrap">
            {
                for categories.iter().map(|cat| {
                    let cat_tasks: Vec<&Value> = tasks
                        .iter()
                        .filter(|t| t.get("Category").and_then(|v| v.as_str()).unwrap_or("Library") == cat.as_str())
                        .collect();
                    html! {
                        <div style="margin-bottom:26px;">
                            <h2 class="jf-settings-section-title" style="margin-bottom:10px;">{cat}</h2>
                            <div class="jf-task-group-card">
                                {
                                    for cat_tasks.iter().map(|t| {
                                        let id = t.get("Id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                        let name = t.get("Name").and_then(|v| v.as_str()).unwrap_or("Task").to_string();
                                        let is_running = t.get("State").and_then(|v| v.as_str()) == Some("Running");
                                        let desc = t.get("Description").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                        let schedule = format_task_schedule(t);
                                        let last_run = format_task_last_run(t);
                                        let next_run = format_task_next_run(t);
                                        let status_class = task_status_class(t);
                                        let auth = auth.clone();
                                        let reload_tick = reload_tick.clone();
                                        let on_toast = on_toast.clone();
                                        html! {
                                            <div class="jf-task-row">
                                                <div class="jf-task-left">
                                                    <span class="jf-task-clock-badge">{icons::refresh(16)}</span>
                                                    <div>
                                                        <div class="jf-task-name">{name}</div>
                                                        {
                                                            if !desc.is_empty() {
                                                                html! { <div class="jf-task-sub">{desc}</div> }
                                                            } else {
                                                                html! {}
                                                            }
                                                        }
                                                        <div class="jf-task-meta">
                                                            {
                                                                if let Some(sched) = schedule {
                                                                    html! { <span class="jf-task-meta-item">{sched}</span> }
                                                                } else {
                                                                    html! {}
                                                                }
                                                            }
                                                            <span class={classes!("jf-task-meta-item", status_class)}>{last_run}</span>
                                                            <span class="jf-task-meta-item">{next_run}</span>
                                                        </div>
                                                    </div>
                                                </div>
                                                <button
                                                    class="jf-icon-btn"
                                                    disabled={is_running}
                                                    title={if is_running { "Task is already running" } else { "Run task" }}
                                                    onclick={Callback::from(move |_| {
                                                        let auth = auth.clone();
                                                        let id = id.clone();
                                                        let reload_tick = reload_tick.clone();
                                                        let on_toast = on_toast.clone();
                                                        spawn_local(async move {
                                                            match api::post_empty(&format!("/ScheduledTasks/Running/{id}"), Some(&auth.token), None).await {
                                                                Ok(_) => {
                                                                    reload_tick.set(*reload_tick + 1);
                                                                    on_toast.emit("Task started".to_string());
                                                                }
                                                                Err(err) => on_toast.emit(format!("Task failed: {err}")),
                                                            }
                                                        });
                                                    })}
                                                >{icons::play_arrow(18)}</button>
                                            </div>
                                        }
                                    })
                                }
                            </div>
                        </div>
                    }
                })
            }
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_scan_url_scans_only_that_library() {
        let url = library_scan_url("lib 1");
        assert!(url.starts_with("/Items/lib%201/Refresh?"), "{url}");
        assert!(url.contains("Recursive=true"), "{url}");
        assert!(url.contains("MetadataRefreshMode=Default"), "{url}");
        assert!(url.contains("ReplaceAllMetadata=false"), "{url}");
        assert!(url.contains("ReplaceAllImages=false"), "{url}");
    }

    #[test]
    fn api_key_revoke_url_uses_numeric_id() {
        let key = json!({ "Id": 7, "AccessToken": "abcd…", "AppName": "Sonarr" });
        assert_eq!(api_key_revoke_url(&key).as_deref(), Some("/Auth/Keys/7"));
        assert_eq!(api_key_revoke_url(&json!({ "AccessToken": "abcd…" })), None);
    }

    #[test]
    fn admin_config_library_settings_and_policies_roundtrip() {
        let mut cfg = AdminConfig {
            hwaccel: "NVENC".into(),
            allow_hevc_encoding: true,
            min_resume_pct: 8,
            max_resume_pct: 92,
            internet_bitrate_limit_mbps: "25".into(),
            nfo_copy_extrafanart: true,
            ..Default::default()
        };
        cfg.library_settings.insert(
            "Movies".into(),
            LibrarySettings {
                save_nfo: true,
                ..Default::default()
            },
        );
        cfg.user_policies.insert(
            "user-1".into(),
            UserExtendedPolicy {
                allow_video_transcoding: false,
                bitrate_limit_mbps: "10".into(),
                ..Default::default()
            },
        );
        cfg.device_names
            .insert("dev-1".into(), "Living Room Apple TV".into());

        let raw = serde_json::to_string(&cfg).expect("serialize AdminConfig");
        let parsed: AdminConfig = serde_json::from_str(&raw).expect("deserialize AdminConfig");
        assert_eq!(parsed, cfg);
        assert!(parsed.library_settings["Movies"].save_nfo);
        assert!(!parsed.user_policies["user-1"].allow_video_transcoding);
        assert_eq!(parsed.device_names["dev-1"], "Living Room Apple TV");

        // Partial JSON forward-compatibility
        let partial: AdminConfig =
            serde_json::from_str(r#"{"min_resume_pct":10}"#).expect("partial AdminConfig");
        assert_eq!(partial.min_resume_pct, 10);
        assert_eq!(partial.max_resume_pct, 90);
        assert_eq!(partial.ffmpeg_path, "Native libav (embedded)");
    }

    #[test]
    fn format_build_commit_and_version_labels() {
        assert_eq!(format_build_commit("0a77f56", false), "0a77f56");
        assert_eq!(format_build_commit("0a77f56", true), "0a77f56-dirty");
        assert_eq!(format_build_commit("unknown", false), "unknown");
        assert_eq!(format_build_commit("", false), "unknown");
        assert_eq!(format_build_commit("   ", false), "unknown");
        assert_eq!(format_build_commit(" abc1234 ", true), "abc1234-dirty");

        assert_eq!(
            format_version_with_commit("12.4.0", "0a77f56", false),
            "12.4.0 (0a77f56)"
        );
        assert_eq!(
            format_version_with_commit("12.4.0", "0a77f56", true),
            "12.4.0 (0a77f56-dirty)"
        );
        assert_eq!(
            format_version_with_commit("12.4.0", "", false),
            "12.4.0 (unknown)"
        );
        // As the page's meta tag gives it.
        assert_eq!(
            format_version_with_commit("12.4.0", "0a77f56-dirty", false),
            "12.4.0 (0a77f56-dirty)"
        );
    }

    #[test]
    fn system_info_deserializes_with_and_without_build_commit() {
        let full: SystemInfo = serde_json::from_str(
            r#"{"Version":"12.4.0","BuildCommit":"0a77f56","BuildDirty":true}"#,
        )
        .unwrap();
        assert_eq!(full.version, "12.4.0");
        assert_eq!(full.build_commit, "0a77f56");
        assert!(full.build_dirty);

        let legacy: SystemInfo = serde_json::from_str(r#"{"Version":"12.4.0"}"#).unwrap();
        assert_eq!(legacy.version, "12.4.0");
        assert_eq!(legacy.build_commit, "");
        assert!(!legacy.build_dirty);
        assert_eq!(
            format_version_with_commit(&legacy.version, &legacy.build_commit, legacy.build_dirty),
            "12.4.0 (unknown)"
        );
    }

    #[test]
    fn task_formatting_helpers_show_schedule_last_run_status_and_next_run() {
        assert_eq!(
            format_task_timestamp("2026-12-30T19:26:49.123456Z"),
            "2026-12-30 19:26 UTC"
        );
        assert_eq!(
            format_task_timestamp("2026-12-30T19:26:49+00:00"),
            "2026-12-30 19:26 UTC"
        );
        assert_eq!(
            format_task_timestamp("2026-12-30T19:26:49+02:00"),
            "2026-12-30 19:26+02:00"
        );

        let interval_task = json!({
            "State": "Idle",
            "Triggers": [{ "Type": "IntervalTrigger", "IntervalTicks": 12i64 * 3600 * 10_000_000 }],
            "LastExecutionResult": {
                "StartTimeUtc": "2026-12-30T07:00:00Z",
                "EndTimeUtc": "2026-12-30T07:01:00Z",
                "Status": "Completed",
                "ErrorMessage": null
            },
            "NextRunTimeUtc": "2026-12-30T19:00:00Z"
        });
        assert_eq!(
            format_task_schedule(&interval_task).as_deref(),
            Some("Every 12 hours")
        );
        assert_eq!(
            format_task_last_run(&interval_task),
            "Last run: 2026-12-30 07:01 UTC · Completed"
        );
        assert_eq!(
            format_task_next_run(&interval_task),
            "Next run: 2026-12-30 19:00 UTC"
        );
        assert_eq!(task_status_class(&interval_task), "jf-task-status-completed");

        let failed_daily = json!({
            "State": "Idle",
            "Triggers": [{ "Type": "DailyTrigger", "TimeOfDayTicks": 3i64 * 3600 * 10_000_000 }],
            "LastExecutionResult": {
                "EndTimeUtc": "2026-12-30T03:00:05Z",
                "Status": "Failed",
                "ErrorMessage": "permission denied"
            },
            "NextRunTimeUtc": "2026-12-31T03:00:00Z"
        });
        assert_eq!(
            format_task_schedule(&failed_daily).as_deref(),
            Some("Daily at 03:00")
        );
        assert_eq!(
            format_task_last_run(&failed_daily),
            "Last run: 2026-12-30 03:00 UTC · Failed: permission denied"
        );
        assert_eq!(task_status_class(&failed_daily), "jf-task-status-failed");

        let never_run = json!({ "State": "Idle", "Triggers": [] });
        assert_eq!(format_task_schedule(&never_run), None);
        assert_eq!(format_task_last_run(&never_run), "Last run: Never");
        assert_eq!(format_task_next_run(&never_run), "Next run: Not scheduled");
        assert_eq!(task_status_class(&never_run), "jf-task-status-idle");

        let running = json!({ "State": "Running", "CurrentProgressPercentage": 45.2 });
        assert_eq!(format_task_next_run(&running), "Running (45%)");
        assert_eq!(task_status_class(&running), "jf-task-status-running");
    }
}
