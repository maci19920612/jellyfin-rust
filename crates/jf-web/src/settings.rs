use std::collections::HashMap;

use gloo_storage::{LocalStorage, Storage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlSelectElement, HtmlTextAreaElement};
use yew::prelude::*;

use crate::api::{self, SubtitlePrefs};
use crate::icons;
use crate::models::{BaseItemDto, SessionAuth};
use crate::router::Route;

const FULL_PREFS_STORAGE_KEY: &str = "jf_rust_user_prefs_v2";
const USER_AVATAR_STORAGE_KEY: &str = "jf_rust_user_avatar_v1";

pub const LANGUAGES: &[(&str, &str)] = &[
    ("", "Any language"),
    ("hun", "Hungarian (Magyar)"),
    ("eng", "English"),
    ("ger", "German (Deutsch)"),
    ("fre", "French (Français)"),
    ("spa", "Spanish (Español)"),
    ("ita", "Italian (Italiano)"),
    ("por", "Portuguese (Português)"),
    ("rus", "Russian (Русский)"),
    ("jpn", "Japanese (日本語)"),
    ("kor", "Korean (한국어)"),
    ("chi", "Chinese (中文)"),
    ("pol", "Polish (Polski)"),
    ("dut", "Dutch (Nederlands)"),
    ("cze", "Czech (Čeština)"),
    ("rum", "Romanian (Română)"),
    ("tur", "Turkish (Türkçe)"),
    ("ukr", "Ukrainian (Українська)"),
];

pub const HOME_SECTION_OPTIONS: &[(&str, &str)] = &[
    ("smalllibrarytiles", "My Media"),
    ("resume", "Continue Watching"),
    ("resumeaudio", "Continue Listening"),
    ("resumebook", "Continue Reading"),
    ("livetv", "Live TV"),
    ("nextup", "Next Up"),
    ("latestmedia", "Recently Added Media"),
    ("none", "None"),
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UserPreferences {
    // Display - Localization
    pub display_language: String,
    pub date_time_locale: String,
    // Display - Appearance
    pub display_mode: String,
    pub theme: String,
    pub disable_server_custom_css: bool,
    pub custom_css: String,
    pub dashboard_theme: String,
    pub screensaver: String,
    pub screensaver_time: u32,
    pub backdrop_screensaver_interval: u32,
    pub photo_slideshow_interval: u32,
    pub faster_animations: bool,
    pub enable_blurred_placeholders: bool,
    // Display - Libraries
    pub library_page_size: u32,
    pub enable_backdrops: bool,
    pub enable_theme_songs: bool,
    pub enable_theme_videos: bool,
    pub display_missing_episodes: bool,
    // Display - Next Up & Details
    pub next_up_max_days: u32,
    pub enable_rewatching_in_next_up: bool,
    pub use_episode_images_in_next_up: bool,
    pub details_banner: bool,

    // Home
    pub hide_watched_in_latest: bool,
    pub home_sections: Vec<String>,
    pub library_order: Vec<String>,
    pub library_show_in_home: HashMap<String, bool>,
    pub library_default_screen: HashMap<String, String>,
    pub library_grouped_folders: HashMap<String, bool>,

    // Playback - Audio
    pub max_audio_channels: String,
    pub preferred_audio_language: String,
    pub play_default_audio_regardless: bool,
    pub disable_vbr_audio: bool,
    // Playback - Video Quality
    pub home_network_quality: String,
    pub chromecast_quality: String,
    pub max_transcode_resolution: String,
    pub limit_max_video_resolution: bool,
    // Playback - Advanced
    pub prefer_fmp4_hls: bool,
    pub cinema_mode: bool,
    pub play_next_episode_auto: bool,
    pub still_watching_prompt: String,
    pub remember_audio_track: bool,
    pub remember_subtitle_track: bool,
    pub show_next_video_info: bool,
    pub chromecast_version: String,
    pub skip_forward_secs: u32,
    pub skip_back_secs: u32,
    // Playback - Media Segment Actions
    pub segment_intro: String,
    pub segment_preview: String,
    pub segment_recap: String,
    pub segment_commercial: String,
    pub segment_outro: String,
    // Playback - Video/Audio Advanced
    pub enable_dts: bool,
    pub enable_truehd: bool,
    pub preferred_transcode_video_codec: String,
    pub preferred_transcode_audio_codec: String,
    pub audio_normalization: String,
    pub always_remux_flac: bool,
    pub always_remux_mp3: bool,

    // Subtitles
    pub subtitle_language: String,
    pub subtitle_mode: String,
    pub burn_subtitles: String,
    pub experimental_pgs_vobsub: bool,
    pub always_burn_when_transcoding: bool,
    pub subtitle_styling: String,
    pub subtitle_text_size: String,
    pub subtitle_text_weight: String,
    pub subtitle_font: String,
    pub subtitle_text_color: String,
    pub subtitle_drop_shadow: String,
    pub subtitle_vertical_position: i32,
    #[serde(default = "default_sub_min_size")]
    pub subtitle_min_size_px: u32,
    #[serde(default = "default_sub_max_size")]
    pub subtitle_max_size_px: u32,
    #[serde(default = "default_sub_position")]
    pub subtitle_position: String,

    // Controls
    pub enable_gamepad: bool,
}

fn default_sub_min_size() -> u32 {
    14
}

fn default_sub_max_size() -> u32 {
    36
}

fn default_sub_position() -> String {
    "Bottom".into()
}

pub fn compute_cue_size_css(prefs: &UserPreferences) -> String {
    let min_px = prefs.subtitle_min_size_px.clamp(8, 72);
    let max_px = prefs.subtitle_max_size_px.clamp(min_px, 96);
    let preferred = match prefs.subtitle_text_size.as_str() {
        "Smaller" => "1.8vw",
        "Small" => "2.2vw",
        "Large" => "3.2vw",
        "Larger" => "3.8vw",
        "Extra Large" => "4.5vw",
        _ => "2.6vw",
    };
    format!("clamp({min_px}px, {preferred}, {max_px}px)")
}

impl Default for UserPreferences {
    fn default() -> Self {
        let sub = api::load_subtitle_prefs();
        Self {
            display_language: "Auto".into(),
            date_time_locale: "Auto".into(),
            display_mode: "Auto".into(),
            theme: "Dark".into(),
            disable_server_custom_css: false,
            custom_css: String::new(),
            dashboard_theme: "Dark".into(),
            screensaver: "None".into(),
            screensaver_time: 180,
            backdrop_screensaver_interval: 5,
            photo_slideshow_interval: 5,
            faster_animations: true,
            enable_blurred_placeholders: true,
            library_page_size: 100,
            enable_backdrops: false,
            enable_theme_songs: false,
            enable_theme_videos: false,
            display_missing_episodes: false,
            next_up_max_days: 365,
            enable_rewatching_in_next_up: false,
            use_episode_images_in_next_up: false,
            details_banner: true,

            hide_watched_in_latest: true,
            home_sections: vec![
                "smalllibrarytiles".into(),
                "resume".into(),
                "resumeaudio".into(),
                "resumebook".into(),
                "livetv".into(),
                "nextup".into(),
                "latestmedia".into(),
                "none".into(),
                "none".into(),
                "none".into(),
            ],
            library_order: Vec::new(),
            library_show_in_home: HashMap::new(),
            library_default_screen: HashMap::new(),
            library_grouped_folders: HashMap::new(),

            max_audio_channels: "Auto".into(),
            preferred_audio_language: String::new(),
            play_default_audio_regardless: true,
            disable_vbr_audio: false,
            home_network_quality: "Auto".into(),
            chromecast_quality: "Auto".into(),
            max_transcode_resolution: "Auto".into(),
            limit_max_video_resolution: false,
            prefer_fmp4_hls: true,
            cinema_mode: true,
            play_next_episode_auto: true,
            still_watching_prompt: "Disabled".into(),
            remember_audio_track: true,
            remember_subtitle_track: true,
            show_next_video_info: true,
            chromecast_version: "Stable".into(),
            skip_forward_secs: 30,
            skip_back_secs: 10,
            segment_intro: "Ask To Skip".into(),
            segment_preview: "None".into(),
            segment_recap: "None".into(),
            segment_commercial: "None".into(),
            segment_outro: "Ask To Skip".into(),
            enable_dts: false,
            enable_truehd: false,
            preferred_transcode_video_codec: "Auto".into(),
            preferred_transcode_audio_codec: "Auto".into(),
            audio_normalization: "Track Gain".into(),
            always_remux_flac: false,
            always_remux_mp3: false,

            subtitle_language: sub.language,
            subtitle_mode: sub.mode,
            burn_subtitles: "Auto".into(),
            experimental_pgs_vobsub: false,
            always_burn_when_transcoding: false,
            subtitle_styling: "Auto".into(),
            subtitle_text_size: "Normal".into(),
            subtitle_text_weight: "Normal".into(),
            subtitle_font: "Default".into(),
            subtitle_text_color: "#ffffff".into(),
            subtitle_drop_shadow: "Drop Shadow".into(),
            subtitle_vertical_position: -2,
            subtitle_min_size_px: default_sub_min_size(),
            subtitle_max_size_px: default_sub_max_size(),
            subtitle_position: default_sub_position(),

            enable_gamepad: false,
        }
    }
}

pub fn load_user_prefs() -> UserPreferences {
    let mut prefs: UserPreferences = LocalStorage::get(FULL_PREFS_STORAGE_KEY).unwrap_or_default();
    if prefs.home_sections.len() < 10 {
        prefs.home_sections.resize(10, "none".into());
    }
    prefs
}

pub fn save_user_prefs_local(prefs: &UserPreferences) {
    let _ = LocalStorage::set(FULL_PREFS_STORAGE_KEY, prefs);
    api::save_subtitle_prefs_local(&SubtitlePrefs {
        language: prefs.subtitle_language.clone(),
        mode: prefs.subtitle_mode.clone(),
    });
    apply_client_preferences(prefs);
}

pub async fn fetch_user_prefs(auth: &SessionAuth) -> UserPreferences {
    let url = format!(
        "/DisplayPreferences/usersettings?userId={}&client=web",
        auth.user.id
    );
    if let Ok(val) = api::get_json::<Value>(&url, Some(&auth.token)).await
        && let Some(cp) = val.get("CustomPrefs").and_then(|v| v.as_object())
    {
        let mut prefs = if let Some(raw) = cp.get("jfUserPreferencesJson").and_then(|v| v.as_str())
        {
            serde_json::from_str::<UserPreferences>(raw).unwrap_or_else(|_| load_user_prefs())
        } else {
            load_user_prefs()
        };
        if let Some(lang) = cp.get("subtitleLanguagePreference").and_then(|v| v.as_str()) {
            prefs.subtitle_language = lang.to_string();
        }
        if let Some(mode) = cp.get("subtitleMode").and_then(|v| v.as_str()) {
            prefs.subtitle_mode = mode.to_string();
        }
        if prefs.home_sections.len() < 10 {
            prefs.home_sections.resize(10, "none".into());
        }
        apply_server_configuration(auth, &mut prefs).await;
        save_user_prefs_local(&prefs);
        return prefs;
    }
    let mut local = load_user_prefs();
    apply_server_configuration(auth, &mut local).await;
    apply_client_preferences(&local);
    local
}

/// Settings the server itself uses come from the user's configuration there.
async fn apply_server_configuration(auth: &SessionAuth, prefs: &mut UserPreferences) {
    let url = format!("/Users/{}/Configuration", auth.user.id);
    if let Ok(config) = api::get_json::<Value>(&url, Some(&auth.token)).await
        && let Some(on) = config.get("DisplayMissingEpisodes").and_then(Value::as_bool)
    {
        prefs.display_missing_episodes = on;
    }
}

pub async fn save_user_prefs(auth: &SessionAuth, prefs: &UserPreferences) -> Result<(), String> {
    save_user_prefs_local(prefs);
    let url = format!(
        "/DisplayPreferences/usersettings?userId={}&client=web",
        auth.user.id
    );
    let serialized = serde_json::to_string(prefs).unwrap_or_else(|_| "{}".into());
    api::post_empty(
        &url,
        Some(&auth.token),
        Some(&json!({
            "CustomPrefs": {
                "subtitleLanguagePreference": prefs.subtitle_language,
                "subtitleMode": prefs.subtitle_mode,
                "jfUserPreferencesJson": serialized
            }
        })),
    )
    .await?;
    api::post_empty(
        &format!("/Users/{}/Configuration", auth.user.id),
        Some(&auth.token),
        Some(&json!({ "DisplayMissingEpisodes": prefs.display_missing_episodes })),
    )
    .await
}

pub fn load_user_avatar(user_id: &str) -> Option<String> {
    let map: HashMap<String, String> = LocalStorage::get(USER_AVATAR_STORAGE_KEY).ok()?;
    map.get(user_id).cloned().filter(|s| !s.is_empty())
}

pub fn save_user_avatar(user_id: &str, data_url: Option<String>) {
    let mut map: HashMap<String, String> =
        LocalStorage::get(USER_AVATAR_STORAGE_KEY).unwrap_or_default();
    match data_url {
        Some(url) if !url.is_empty() => {
            map.insert(user_id.to_string(), url);
        }
        _ => {
            map.remove(user_id);
        }
    }
    let _ = LocalStorage::set(USER_AVATAR_STORAGE_KEY, &map);
}

pub fn apply_client_preferences(prefs: &UserPreferences) {
    let doc = gloo_utils::document();
    let (bg, bg_card, bg_elev, text, accent) = match prefs.theme.as_str() {
        "Blue Radiance" => ("#0b1420", "#132236", "#1a2f4a", "#edf3fa", "#00a4dc"),
        "Purple Haze" => ("#140d1f", "#1f1630", "#2a1f40", "#f2ecfa", "#aa5cc3"),
        "Apple TV" => ("#1c1c1e", "#2c2c2e", "#3a3a3c", "#f5f5f7", "#0a84ff"),
        "Light" => ("#f2f2f5", "#ffffff", "#e6e6eb", "#18181b", "#0086b8"),
        _ => ("#101010", "#181818", "#202020", "#e6e6e6", "#00a4dc"),
    };
    let cue_size = compute_cue_size_css(prefs);
    let cue_weight = if prefs.subtitle_text_weight == "Bold" {
        "700"
    } else {
        "400"
    };
    let cue_font = match prefs.subtitle_font.as_str() {
        "Sans-serif" => "Arial, Helvetica, sans-serif",
        "Serif" => "Georgia, 'Times New Roman', serif",
        "Monospace" | "Typewriter" => "'Courier New', Courier, monospace",
        _ => "'Noto Sans', -apple-system, BlinkMacSystemFont, sans-serif",
    };
    let cue_shadow = match prefs.subtitle_drop_shadow.as_str() {
        "None" => "none",
        "Raised" => "0 -1px 2px rgba(0,0,0,0.9), 0 2px 3px rgba(0,0,0,0.95)",
        "Depressed" => "0 1px 1px rgba(255,255,255,0.25), 0 -1px 2px rgba(0,0,0,0.95)",
        "Uniform" => "-1px -1px 0 #000, 1px -1px 0 #000, -1px 1px 0 #000, 1px 1px 0 #000",
        _ => "0 2px 4px rgba(0,0,0,0.9)",
    };

    let safe_cue_color = if prefs.subtitle_text_color.len() == 7
        && prefs.subtitle_text_color.starts_with('#')
        && prefs.subtitle_text_color[1..]
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
    {
        prefs.subtitle_text_color.as_str()
    } else {
        "#ffffff"
    };
    let sanitize_custom_css = |raw: &str| -> String {
        let mut no_comments = String::with_capacity(raw.len());
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '/' && chars.peek() == Some(&'*') {
                chars.next();
                while let Some(n) = chars.next() {
                    if n == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
                no_comments.push(' ');
            } else {
                no_comments.push(c);
            }
        }
        no_comments
            .lines()
            .filter(|line| {
                let lower = line.to_ascii_lowercase();
                !lower.contains("@import")
                    && !lower.contains("url(")
                    && !lower.contains("expression(")
                    && !lower.contains("behavior:")
                    && !lower.contains('\\')
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let safe_custom_css = sanitize_custom_css(&prefs.custom_css);

    let css = format!(
        ":root {{ --bg: {bg}; --bg-card: {bg_card}; --bg-elevated: {bg_elev}; --text: {text}; --accent: {accent}; --jf-cue-size: {cue_size}; --jf-cue-weight: {cue_weight}; --jf-cue-font: {cue_font}; --jf-cue-color: {safe_cue_color}; --jf-cue-shadow: {cue_shadow}; }}\n{safe_custom_css}",
    );

    if let Some(head) = doc.head() {
        let style_el = match doc.get_element_by_id("jf-user-custom-css") {
            Some(el) => el,
            None => {
                if let Ok(el) = doc.create_element("style") {
                    el.set_id("jf-user-custom-css");
                    let _ = head.append_child(&el);
                    el
                } else {
                    return;
                }
            }
        };
        style_el.set_text_content(Some(&css));
    }
}

#[derive(Properties, PartialEq)]
pub struct SettingsProps {
    pub auth: SessionAuth,
    pub section: Option<String>,
    pub on_navigate: Callback<Route>,
    pub on_toast: Callback<String>,
}

#[function_component(SettingsView)]
pub fn settings_view(props: &SettingsProps) -> Html {
    let prefs = use_state(load_user_prefs);
    let libraries = use_state(Vec::<BaseItemDto>::new);
    let saving = use_state(|| false);

    // Profile password state
    let current_pw = use_state(String::new);
    let new_pw = use_state(String::new);
    let confirm_pw = use_state(String::new);
    let avatar_url = use_state(|| load_user_avatar(&props.auth.user.id));
    let show_avatar_input = use_state(|| false);
    let avatar_draft = use_state(String::new);

    // Subtitle preview toggle
    let show_sub_preview = use_state(|| false);
    let loading = use_state(|| true);

    {
        let auth = props.auth.clone();
        let prefs = prefs.clone();
        let libraries = libraries.clone();
        let loading = loading.clone();
        use_effect_with(auth.user.id.clone(), move |_| {
            loading.set(true);
            spawn_local(async move {
                let loaded = fetch_user_prefs(&auth).await;
                prefs.set(loaded);
                if let Ok(views) = api::fetch_views(&auth).await {
                    libraries.set(views);
                }
                loading.set(false);
            });
            || ()
        });
    }

    let on_save_prefs = {
        let auth = props.auth.clone();
        let prefs = prefs.clone();
        let saving = saving.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let auth = auth.clone();
            let cur = (*prefs).clone();
            let saving = saving.clone();
            let on_toast = on_toast.clone();
            saving.set(true);
            spawn_local(async move {
                match save_user_prefs(&auth, &cur).await {
                    Ok(()) => on_toast.emit("Settings saved".to_string()),
                    Err(err) => on_toast.emit(format!("Saved locally (server sync failed: {err})")),
                }
                saving.set(false);
            });
        })
    };

    let section = props.section.as_deref();

    if *loading && section.is_some() {
        return html! {
            <main class="jf-main">
                {icons::page_spinner("Loading settings")}
            </main>
        };
    }

    match section {
        None => render_hub(&props.auth, &props.on_navigate),
        Some("profile") => {
            let on_save_password = {
                let auth = props.auth.clone();
                let current_pw = current_pw.clone();
                let new_pw = new_pw.clone();
                let confirm_pw = confirm_pw.clone();
                let saving = saving.clone();
                let on_toast = props.on_toast.clone();
                Callback::from(move |e: SubmitEvent| {
                    e.prevent_default();
                    if *new_pw != *confirm_pw {
                        on_toast.emit("New password and confirmation do not match".to_string());
                        return;
                    }
                    let auth = auth.clone();
                    let cur = (*current_pw).clone();
                    let next = (*new_pw).clone();
                    let current_pw = current_pw.clone();
                    let new_pw = new_pw.clone();
                    let confirm_pw = confirm_pw.clone();
                    let saving = saving.clone();
                    let on_toast = on_toast.clone();
                    saving.set(true);
                    spawn_local(async move {
                        let url = format!("/Users/{}/Password", auth.user.id);
                        match api::post_empty(
                            &url,
                            Some(&auth.token),
                            Some(&json!({
                                "CurrentPw": cur,
                                "NewPw": next,
                                "ResetPassword": false
                            })),
                        )
                        .await
                        {
                            Ok(()) => {
                                current_pw.set(String::new());
                                new_pw.set(String::new());
                                confirm_pw.set(String::new());
                                on_toast.emit("Password updated".to_string());
                            }
                            Err(err) => on_toast.emit(format!("Password update failed: {err}")),
                        }
                        saving.set(false);
                    });
                })
            };

            let on_save_avatar = {
                let uid = props.auth.user.id.clone();
                let avatar_draft = avatar_draft.clone();
                let avatar_url = avatar_url.clone();
                let show_avatar_input = show_avatar_input.clone();
                let on_toast = props.on_toast.clone();
                Callback::from(move |_| {
                    let trimmed = avatar_draft.trim().to_string();
                    let next = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    };
                    save_user_avatar(&uid, next.clone());
                    avatar_url.set(next);
                    show_avatar_input.set(false);
                    on_toast.emit("Profile image updated".to_string());
                })
            };

            html! {
                <div class="jf-settings-page">
                    <div class="jf-profile-head">
                        <div class="jf-profile-avatar-lg">
                            {
                                if let Some(url) = (*avatar_url).clone() {
                                    html! { <img src={url} alt={props.auth.user.name.clone()} /> }
                                } else {
                                    icons::person(110)
                                }
                            }
                        </div>
                        <div class="jf-profile-meta">
                            <h1>{&props.auth.user.name}</h1>
                            <button
                                type="button"
                                class="jf-btn jf-btn-primary"
                                onclick={Callback::from({
                                    let show_avatar_input = show_avatar_input.clone();
                                    let avatar_draft = avatar_draft.clone();
                                    let cur_avatar = (*avatar_url).clone().unwrap_or_default();
                                    move |_| {
                                        avatar_draft.set(cur_avatar.clone());
                                        show_avatar_input.set(!*show_avatar_input);
                                    }
                                })}
                            >{"Add Image"}</button>
                            {
                                if *show_avatar_input {
                                    html! {
                                        <div class="jf-avatar-picker-row">
                                            <input
                                                class="jf-input"
                                                placeholder="Paste image URL (leave blank to clear)"
                                                value={(*avatar_draft).clone()}
                                                oninput={Callback::from({
                                                    let avatar_draft = avatar_draft.clone();
                                                    move |e: InputEvent| {
                                                        let i: HtmlInputElement = e.target_unchecked_into();
                                                        avatar_draft.set(i.value());
                                                    }
                                                })}
                                            />
                                            <button type="button" class="jf-btn jf-btn-primary" onclick={on_save_avatar}>{"Save"}</button>
                                        </div>
                                    }
                                } else {
                                    html! {}
                                }
                            }
                        </div>
                    </div>

                    <form class="jf-settings-form" onsubmit={on_save_password}>
                        <div class="jf-field">
                            <label>{"Current password"}</label>
                            <input
                                type="password"
                                class="jf-input"
                                value={(*current_pw).clone()}
                                oninput={Callback::from({
                                    let current_pw = current_pw.clone();
                                    move |e: InputEvent| {
                                        let i: HtmlInputElement = e.target_unchecked_into();
                                        current_pw.set(i.value());
                                    }
                                })}
                            />
                        </div>
                        <div class="jf-field">
                            <label>{"New password"}</label>
                            <input
                                type="password"
                                class="jf-input"
                                value={(*new_pw).clone()}
                                oninput={Callback::from({
                                    let new_pw = new_pw.clone();
                                    move |e: InputEvent| {
                                        let i: HtmlInputElement = e.target_unchecked_into();
                                        new_pw.set(i.value());
                                    }
                                })}
                            />
                        </div>
                        <div class="jf-field">
                            <label>{"New password confirm"}</label>
                            <input
                                type="password"
                                class="jf-input"
                                value={(*confirm_pw).clone()}
                                oninput={Callback::from({
                                    let confirm_pw = confirm_pw.clone();
                                    move |e: InputEvent| {
                                        let i: HtmlInputElement = e.target_unchecked_into();
                                        confirm_pw.set(i.value());
                                    }
                                })}
                            />
                        </div>
                        <button type="submit" class="jf-btn jf-btn-primary jf-save-full" disabled={*saving}>
                            {if *saving { "Saving..." } else { "Save Password" }}
                        </button>
                    </form>
                </div>
            }
        }
        Some("display") => render_display(&prefs, *saving, on_save_prefs),
        Some("home") => render_home(&prefs, &libraries, *saving, on_save_prefs),
        Some("playback") => render_playback(&prefs, *saving, on_save_prefs),
        Some("subtitles") => render_subtitles(&prefs, &show_sub_preview, *saving, on_save_prefs),
        Some("controls") => render_controls(&prefs, *saving, on_save_prefs),
        _ => render_hub(&props.auth, &props.on_navigate),
    }
}

fn render_hub(auth: &SessionAuth, on_navigate: &Callback<Route>) -> Html {
    let entries: &[(&str, &str, Html)] = &[
        ("profile", "Profile", icons::person(20)),
        ("display", "Display", icons::tv(20)),
        ("home", "Home", icons::home_icon(20)),
        ("playback", "Playback", icons::play_circle(20)),
        ("subtitles", "Subtitles", icons::closed_caption(20)),
        ("controls", "Controls", icons::keyboard_icon(20)),
    ];
    html! {
        <div class="jf-settings-hub">
            <h1 class="jf-settings-hub-title">{&auth.user.name}</h1>
            <div class="jf-settings-hub-list">
                {
                    for entries.iter().map(|(key, label, icon)| {
                        let sec = (*key).to_string();
                        let on_navigate = on_navigate.clone();
                        html! {
                            <button
                                class="jf-settings-hub-row"
                                onclick={Callback::from(move |_| on_navigate.emit(Route::Settings { section: Some(sec.clone()) }))}
                            >
                                <span class="jf-settings-hub-icon">{icon.clone()}</span>
                                <span>{*label}</span>
                            </button>
                        }
                    })
                }
            </div>
        </div>
    }
}

fn select_field(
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

fn checkbox_field(
    label: &str,
    checked: bool,
    help: Option<&str>,
    on_toggle: Callback<bool>,
) -> Html {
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

fn number_field(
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

fn upd<F>(prefs: &UseStateHandle<UserPreferences>, f: F) -> Callback<String>
where
    F: Fn(&mut UserPreferences, String) + 'static,
{
    let prefs = prefs.clone();
    Callback::from(move |v: String| {
        let mut next = (*prefs).clone();
        f(&mut next, v);
        prefs.set(next);
    })
}

fn upd_bool<F>(prefs: &UseStateHandle<UserPreferences>, f: F) -> Callback<bool>
where
    F: Fn(&mut UserPreferences, bool) + 'static,
{
    let prefs = prefs.clone();
    Callback::from(move |v: bool| {
        let mut next = (*prefs).clone();
        f(&mut next, v);
        prefs.set(next);
    })
}

fn upd_u32<F>(prefs: &UseStateHandle<UserPreferences>, f: F) -> Callback<u32>
where
    F: Fn(&mut UserPreferences, u32) + 'static,
{
    let prefs = prefs.clone();
    Callback::from(move |v: u32| {
        let mut next = (*prefs).clone();
        f(&mut next, v);
        prefs.set(next);
    })
}

fn render_display(
    prefs: &UseStateHandle<UserPreferences>,
    saving: bool,
    on_save: Callback<SubmitEvent>,
) -> Html {
    let p = (**prefs).clone();
    html! {
        <div class="jf-settings-page">
            <form class="jf-settings-form" onsubmit={on_save}>
                <h2 class="jf-settings-section-title">{"Localization"}</h2>
                {select_field(
                    "Display language",
                    &p.display_language,
                    &[
                        ("Auto", "Auto"),
                        ("English", "English"),
                        ("Hungarian", "Hungarian (Magyar)"),
                        ("German", "German (Deutsch)"),
                        ("French", "French (Français)"),
                        ("Spanish", "Spanish (Español)"),
                    ],
                    Some("Translating Jellyfin is an ongoing project."),
                    upd(prefs, |s, v| s.display_language = v),
                )}
                {select_field(
                    "Date time locale",
                    &p.date_time_locale,
                    &[
                        ("Auto", "Auto"),
                        ("en-US", "English (United States)"),
                        ("en-GB", "English (United Kingdom)"),
                        ("hu-HU", "Hungarian (Hungary)"),
                        ("de-DE", "German (Germany)"),
                    ],
                    None,
                    upd(prefs, |s, v| s.date_time_locale = v),
                )}

                <h2 class="jf-settings-section-title">{"Display"}</h2>
                {select_field(
                    "Display mode",
                    &p.display_mode,
                    &[("Auto", "Auto"), ("Desktop", "Desktop"), ("Mobile", "Mobile"), ("TV", "TV")],
                    Some("Select the layout style you want for the interface. Changes will take effect after manually reloading the web client."),
                    upd(prefs, |s, v| s.display_mode = v),
                )}
                {select_field(
                    "Theme",
                    &p.theme,
                    &[
                        ("Dark", "Dark"),
                        ("Blue Radiance", "Blue Radiance"),
                        ("Apple TV", "Apple TV"),
                        ("Purple Haze", "Purple Haze"),
                        ("Light", "Light"),
                    ],
                    None,
                    upd(prefs, |s, v| s.theme = v),
                )}
                {checkbox_field(
                    "Disable server-provided custom CSS code",
                    p.disable_server_custom_css,
                    Some("Disable custom CSS code for theming/branding provided from the server."),
                    upd_bool(prefs, |s, v| s.disable_server_custom_css = v),
                )}
                <div class="jf-field">
                    <label>{"Custom CSS code"}</label>
                    <textarea
                        class="jf-input"
                        rows="3"
                        value={p.custom_css.clone()}
                        oninput={Callback::from({
                            let prefs = prefs.clone();
                            move |e: InputEvent| {
                                let t: HtmlTextAreaElement = e.target_unchecked_into();
                                let mut next = (*prefs).clone();
                                next.custom_css = t.value();
                                prefs.set(next);
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Custom CSS code for styling which applies to this client only. You may want to disable server custom CSS code."}</div>
                </div>
                {select_field(
                    "Server Dashboard Theme",
                    &p.dashboard_theme,
                    &[
                        ("Dark", "Dark"),
                        ("Blue Radiance", "Blue Radiance"),
                        ("Purple Haze", "Purple Haze"),
                        ("Light", "Light"),
                    ],
                    None,
                    upd(prefs, |s, v| s.dashboard_theme = v),
                )}
                {select_field(
                    "Screensaver",
                    &p.screensaver,
                    &[
                        ("None", "None"),
                        ("Backdrop Screensaver", "Backdrop Screensaver"),
                        ("Logo Screensaver", "Logo Screensaver"),
                    ],
                    None,
                    upd(prefs, |s, v| s.screensaver = v),
                )}
                {number_field(
                    "Screensaver Time",
                    p.screensaver_time,
                    Some("The amount of time in seconds of inactivity required to start the screensaver."),
                    upd_u32(prefs, |s, v| s.screensaver_time = v),
                )}
                {number_field(
                    "Backdrop Screensaver Interval",
                    p.backdrop_screensaver_interval,
                    Some("The time in seconds between different backdrops when using the backdrop screensaver."),
                    upd_u32(prefs, |s, v| s.backdrop_screensaver_interval = v),
                )}
                {number_field(
                    "Photo Slideshow Interval",
                    p.photo_slideshow_interval,
                    Some("The time in seconds each photo is displayed in slideshows."),
                    upd_u32(prefs, |s, v| s.photo_slideshow_interval = v),
                )}
                {checkbox_field(
                    "Faster animations",
                    p.faster_animations,
                    Some("Use faster animations and transitions."),
                    upd_bool(prefs, |s, v| s.faster_animations = v),
                )}
                {checkbox_field(
                    "Enable blurred placeholders for images",
                    p.enable_blurred_placeholders,
                    Some("Images that are still being loaded will be displayed with a unique placeholder."),
                    upd_bool(prefs, |s, v| s.enable_blurred_placeholders = v),
                )}

                <h2 class="jf-settings-section-title">{"Libraries"}</h2>
                {number_field(
                    "Library page size",
                    p.library_page_size,
                    Some("Set the amount of items to show on a library page. Setting a value of 0 will disable pagination."),
                    upd_u32(prefs, |s, v| s.library_page_size = v),
                )}
                {checkbox_field(
                    "Backdrops",
                    p.enable_backdrops,
                    Some("Display the backdrops in the background of some pages while browsing the library."),
                    upd_bool(prefs, |s, v| s.enable_backdrops = v),
                )}
                {checkbox_field(
                    "Theme songs",
                    p.enable_theme_songs,
                    Some("Play the theme songs in background while browsing the library."),
                    upd_bool(prefs, |s, v| s.enable_theme_songs = v),
                )}
                {checkbox_field(
                    "Theme videos",
                    p.enable_theme_videos,
                    Some("Play theme videos in the background while browsing the library."),
                    upd_bool(prefs, |s, v| s.enable_theme_videos = v),
                )}
                {checkbox_field(
                    "Display missing episodes within seasons",
                    p.display_missing_episodes,
                    Some("Shows the episodes a metadata plugin such as TheTVDB lists that you have no file for."),
                    upd_bool(prefs, |s, v| s.display_missing_episodes = v),
                )}

                <h2 class="jf-settings-section-title">{"Next Up"}</h2>
                {number_field(
                    "Max days in 'Next Up'",
                    p.next_up_max_days,
                    Some("Set the maximum amount of days a show should stay in the 'Next Up' list without watching it."),
                    upd_u32(prefs, |s, v| s.next_up_max_days = v),
                )}
                {checkbox_field(
                    "Enable Rewatching in Next Up",
                    p.enable_rewatching_in_next_up,
                    Some("Enable showing already watched episodes in 'Next Up' sections."),
                    upd_bool(prefs, |s, v| s.enable_rewatching_in_next_up = v),
                )}
                {checkbox_field(
                    "Use episode images in 'Next Up' and 'Continue Watching' sections",
                    p.use_episode_images_in_next_up,
                    Some("'Next Up' and 'Continue Watching' sections will use episode images as thumbnails instead of the primary thumbnail of the show."),
                    upd_bool(prefs, |s, v| s.use_episode_images_in_next_up = v),
                )}

                <h2 class="jf-settings-section-title">{"Item Details"}</h2>
                {checkbox_field(
                    "Details Banner",
                    p.details_banner,
                    Some("Display a banner image at the top of the item details page."),
                    upd_bool(prefs, |s, v| s.details_banner = v),
                )}

                <button type="submit" class="jf-btn jf-btn-primary jf-save-full" disabled={saving}>
                    {if saving { "Saving..." } else { "Save" }}
                </button>
            </form>
        </div>
    }
}

fn render_home(
    prefs: &UseStateHandle<UserPreferences>,
    libraries: &[BaseItemDto],
    saving: bool,
    on_save: Callback<SubmitEvent>,
) -> Html {
    let p = (**prefs).clone();

    // Order libraries according to prefs.library_order
    let mut ordered_libs: Vec<BaseItemDto> = Vec::new();
    for id in &p.library_order {
        if let Some(lib) = libraries.iter().find(|l| &l.id == id) {
            ordered_libs.push(lib.clone());
        }
    }
    for lib in libraries {
        if !ordered_libs.iter().any(|l| l.id == lib.id) {
            ordered_libs.push(lib.clone());
        }
    }
    let ordered_ids: Vec<String> = ordered_libs.iter().map(|l| l.id.clone()).collect();

    html! {
        <div class="jf-settings-page">
            <form class="jf-settings-form" onsubmit={on_save}>
                <h2 class="jf-settings-section-title">{"Home"}</h2>
                {checkbox_field(
                    "Hide watched content from 'Recently Added Media'",
                    p.hide_watched_in_latest,
                    None,
                    upd_bool(prefs, |s, v| s.hide_watched_in_latest = v),
                )}

                {
                    for (0..10).map(|idx| {
                        let cur = p.home_sections.get(idx).cloned().unwrap_or_else(|| "none".into());
                        let label = format!("Home screen section {}", idx + 1);
                        let prefs = prefs.clone();
                        select_field(
                            &label,
                            &cur,
                            HOME_SECTION_OPTIONS,
                            None,
                            Callback::from(move |v: String| {
                                let mut next = (*prefs).clone();
                                if next.home_sections.len() < 10 {
                                    next.home_sections.resize(10, "none".into());
                                }
                                next.home_sections[idx] = v;
                                prefs.set(next);
                            }),
                        )
                    })
                }

                <h2 class="jf-settings-section-title">{"Library Order"}</h2>
                <div class="jf-lib-order-list">
                    {
                        for ordered_libs.iter().enumerate().map(|(idx, lib)| {
                            let ids_up = ordered_ids.clone();
                            let ids_dn = ordered_ids.clone();
                            let prefs_up = prefs.clone();
                            let prefs_dn = prefs.clone();
                            let last = ordered_libs.len().saturating_sub(1);
                            html! {
                                <div class="jf-lib-order-row">
                                    <div class="jf-lib-order-left">
                                        <span class="jf-lib-order-badge">{icons::folder(18)}</span>
                                        <span>{&lib.name}</span>
                                    </div>
                                    <div class="jf-lib-order-actions">
                                        <button
                                            type="button"
                                            class="jf-icon-btn"
                                            title="Move up"
                                            disabled={idx == 0}
                                            onclick={Callback::from(move |_| {
                                                if idx > 0 {
                                                    let mut order = ids_up.clone();
                                                    order.swap(idx - 1, idx);
                                                    let mut next = (*prefs_up).clone();
                                                    next.library_order = order;
                                                    prefs_up.set(next);
                                                }
                                            })}
                                        >{icons::arrow_up(16)}</button>
                                        <button
                                            type="button"
                                            class="jf-icon-btn"
                                            title="Move down"
                                            disabled={idx >= last}
                                            onclick={Callback::from(move |_| {
                                                if idx < last {
                                                    let mut order = ids_dn.clone();
                                                    order.swap(idx, idx + 1);
                                                    let mut next = (*prefs_dn).clone();
                                                    next.library_order = order;
                                                    prefs_dn.set(next);
                                                }
                                            })}
                                        >{icons::arrow_down(16)}</button>
                                    </div>
                                </div>
                            }
                        })
                    }
                </div>

                {
                    for ordered_libs.iter().map(|lib| {
                        let lib_id = lib.id.clone();
                        let show_in_home = p.library_show_in_home.get(&lib_id).copied().unwrap_or(true);
                        let default_scr = p
                            .library_default_screen
                            .get(&lib_id)
                            .cloned()
                            .unwrap_or_else(|| lib.name.clone());
                        let id_cb1 = lib_id.clone();
                        let id_cb2 = lib_id.clone();
                        let default_opts: Vec<(&str, &str)> = if lib.collection_type.as_deref() == Some("tvshows") {
                            vec![("Shows", "Shows"), ("Suggestions", "Suggestions"), ("Upcoming", "Upcoming"), ("Genres", "Genres"), ("Favorites", "Favorites")]
                        } else {
                            vec![("Movies", "Movies"), ("Suggestions", "Suggestions"), ("Trailers", "Trailers"), ("Favorites", "Favorites"), ("Genres", "Genres")]
                        };
                        html! {
                            <div class="jf-home-lib-section">
                                <h2 class="jf-settings-section-title">{&lib.name}</h2>
                                {checkbox_field(
                                    "Display in home screen sections such as 'Recently Added Media' and 'Continue Watching'",
                                    show_in_home,
                                    None,
                                    upd_bool(prefs, move |s, v| {
                                        s.library_show_in_home.insert(id_cb1.clone(), v);
                                    }),
                                )}
                                {select_field(
                                    "Default screen",
                                    &default_scr,
                                    &default_opts,
                                    None,
                                    upd(prefs, move |s, v| {
                                        s.library_default_screen.insert(id_cb2.clone(), v);
                                    }),
                                )}
                            </div>
                        }
                    })
                }

                <h2 class="jf-settings-section-title">{"Library Folders"}</h2>
                <div class="jf-field-help" style="margin-bottom:8px;">
                    {"Automatically group content from the following folders into views such as 'Movies', 'Music' and 'TV'"}
                </div>
                {
                    for ordered_libs.iter().map(|lib| {
                        let lib_id = lib.id.clone();
                        let grouped = p.library_grouped_folders.get(&lib_id).copied().unwrap_or(false);
                        checkbox_field(
                            &lib.name,
                            grouped,
                            None,
                            upd_bool(prefs, move |s, v| {
                                s.library_grouped_folders.insert(lib_id.clone(), v);
                            }),
                        )
                    })
                }
                <div class="jf-field-help" style="margin-bottom:14px;">
                    {"Folders that are unchecked will be displayed by themselves in their own view."}
                </div>

                <button type="submit" class="jf-btn jf-btn-primary jf-save-full" disabled={saving}>
                    {if saving { "Saving..." } else { "Save" }}
                </button>
            </form>
        </div>
    }
}

fn render_playback(
    prefs: &UseStateHandle<UserPreferences>,
    saving: bool,
    on_save: Callback<SubmitEvent>,
) -> Html {
    let p = (**prefs).clone();
    let quality_opts: &[(&str, &str)] = &[
        ("Auto", "Auto"),
        ("120 Mbps", "120 Mbps"),
        ("80 Mbps", "80 Mbps"),
        ("40 Mbps", "40 Mbps"),
        ("20 Mbps", "20 Mbps"),
        ("8 Mbps", "8 Mbps"),
        ("4 Mbps", "4 Mbps"),
        ("1.5 Mbps", "1.5 Mbps"),
    ];
    let segment_opts: &[(&str, &str)] = &[
        ("None", "None"),
        ("Ask To Skip", "Ask To Skip"),
        ("Auto Skip", "Auto Skip"),
    ];
    let skip_opts: &[(&str, &str)] = &[
        ("5", "5 seconds"),
        ("10", "10 seconds"),
        ("15", "15 seconds"),
        ("30", "30 seconds"),
        ("60", "60 seconds"),
    ];
    let skip_fwd_str = p.skip_forward_secs.to_string();
    let skip_back_str = p.skip_back_secs.to_string();

    html! {
        <div class="jf-settings-page">
            <form class="jf-settings-form" onsubmit={on_save}>
                <h2 class="jf-settings-section-title">{"Audio Settings"}</h2>
                {select_field(
                    "Maximum Allowed Audio Channels",
                    &p.max_audio_channels,
                    &[("Auto", "Auto"), ("Stereo", "Stereo"), ("5.1", "5.1"), ("7.1", "7.1")],
                    None,
                    upd(prefs, |s, v| s.max_audio_channels = v),
                )}
                {select_field(
                    "Preferred audio language",
                    &p.preferred_audio_language,
                    LANGUAGES,
                    None,
                    upd(prefs, |s, v| s.preferred_audio_language = v),
                )}
                {checkbox_field(
                    "Play default audio track regardless of language",
                    p.play_default_audio_regardless,
                    None,
                    upd_bool(prefs, |s, v| s.play_default_audio_regardless = v),
                )}
                {checkbox_field(
                    "Disable VBR audio encoding",
                    p.disable_vbr_audio,
                    Some("Prevent the server from encoding audio with VBR for this client."),
                    upd_bool(prefs, |s, v| s.disable_vbr_audio = v),
                )}

                <h2 class="jf-settings-section-title">{"Video Quality"}</h2>
                {select_field(
                    "Home network quality",
                    &p.home_network_quality,
                    quality_opts,
                    None,
                    upd(prefs, |s, v| s.home_network_quality = v),
                )}
                {select_field(
                    "Google Cast streaming quality",
                    &p.chromecast_quality,
                    quality_opts,
                    None,
                    upd(prefs, |s, v| s.chromecast_quality = v),
                )}
                {select_field(
                    "Maximum Allowed Video Transcoding Resolution",
                    &p.max_transcode_resolution,
                    &[("Auto", "Auto"), ("2160p", "2160p"), ("1080p", "1080p"), ("720p", "720p"), ("480p", "480p")],
                    None,
                    upd(prefs, |s, v| s.max_transcode_resolution = v),
                )}
                {checkbox_field(
                    "Limit maximum supported video resolution",
                    p.limit_max_video_resolution,
                    Some("Use 'Maximum Allowed Video Transcoding Resolution' as maximum supported video resolution."),
                    upd_bool(prefs, |s, v| s.limit_max_video_resolution = v),
                )}

                <h2 class="jf-settings-section-title">{"Advanced"}</h2>
                {checkbox_field(
                    "Prefer fMP4-HLS Media Container",
                    p.prefer_fmp4_hls,
                    Some("Prefer to use fMP4 as the default container for HLS, making it possible to direct stream HEVC and AV1 content on supported devices."),
                    upd_bool(prefs, |s, v| s.prefer_fmp4_hls = v),
                )}
                {checkbox_field(
                    "Cinema mode",
                    p.cinema_mode,
                    Some("Cinema mode brings the theater experience straight to your living room with the ability to play trailers and custom intros before the main feature."),
                    upd_bool(prefs, |s, v| s.cinema_mode = v),
                )}
                {checkbox_field(
                    "Play next episode automatically",
                    p.play_next_episode_auto,
                    None,
                    upd_bool(prefs, |s, v| s.play_next_episode_auto = v),
                )}
                {select_field(
                    "Still Watching Prompt",
                    &p.still_watching_prompt,
                    &[
                        ("Disabled", "Disabled"),
                        ("After 2 episodes", "After 2 episodes"),
                        ("After 3 episodes", "After 3 episodes"),
                        ("After 5 episodes", "After 5 episodes"),
                    ],
                    None,
                    upd(prefs, |s, v| s.still_watching_prompt = v),
                )}
                {checkbox_field(
                    "Set audio track based on previous item",
                    p.remember_audio_track,
                    Some("Try to set the audio track to the closest match to the last video."),
                    upd_bool(prefs, |s, v| s.remember_audio_track = v),
                )}
                {checkbox_field(
                    "Set subtitle track based on previous item",
                    p.remember_subtitle_track,
                    Some("Try to set the subtitle track to the closest match to the last video."),
                    upd_bool(prefs, |s, v| s.remember_subtitle_track = v),
                )}
                {checkbox_field(
                    "Show next video info during playback",
                    p.show_next_video_info,
                    Some("At the end of a video, display info about the next video coming up in the current playlist."),
                    upd_bool(prefs, |s, v| s.show_next_video_info = v),
                )}
                {select_field(
                    "Google Cast Version",
                    &p.chromecast_version,
                    &[("Stable", "Stable"), ("Unstable", "Unstable")],
                    None,
                    upd(prefs, |s, v| s.chromecast_version = v),
                )}
                {select_field(
                    "Skip forward length",
                    &skip_fwd_str,
                    skip_opts,
                    None,
                    upd(prefs, |s, v| if let Ok(n) = v.parse() { s.skip_forward_secs = n; }),
                )}
                {select_field(
                    "Skip back length",
                    &skip_back_str,
                    skip_opts,
                    None,
                    upd(prefs, |s, v| if let Ok(n) = v.parse() { s.skip_back_secs = n; }),
                )}

                <h3 class="jf-settings-subtitle">{"Media Segment Actions"}</h3>
                {select_field("Intro Segments", &p.segment_intro, segment_opts, None, upd(prefs, |s, v| s.segment_intro = v))}
                {select_field("Preview Segments", &p.segment_preview, segment_opts, None, upd(prefs, |s, v| s.segment_preview = v))}
                {select_field("Recap Segments", &p.segment_recap, segment_opts, None, upd(prefs, |s, v| s.segment_recap = v))}
                {select_field("Commercial Segments", &p.segment_commercial, segment_opts, None, upd(prefs, |s, v| s.segment_commercial = v))}
                {select_field("Outro Segments", &p.segment_outro, segment_opts, None, upd(prefs, |s, v| s.segment_outro = v))}

                <h2 class="jf-settings-section-title">{"Video Advanced"}</h2>
                {checkbox_field(
                    "Enable DTS (DCA)",
                    p.enable_dts,
                    Some("Only enable if your device supports DTS or is connected to a compatible audio receiver, otherwise it may cause playback failure."),
                    upd_bool(prefs, |s, v| s.enable_dts = v),
                )}
                {checkbox_field(
                    "Enable TrueHD",
                    p.enable_truehd,
                    Some("Only enable if your device supports TrueHD or is connected to a compatible audio receiver, otherwise it may cause playback failure."),
                    upd_bool(prefs, |s, v| s.enable_truehd = v),
                )}
                {select_field(
                    "Preferred transcode video codec",
                    &p.preferred_transcode_video_codec,
                    &[("Auto", "Auto"), ("H264", "H264"), ("HEVC", "HEVC"), ("AV1", "AV1"), ("VP9", "VP9")],
                    Some("Select the preferred video codec to transcode to. If the preferred codec is not supported, the server will use the next best available codec."),
                    upd(prefs, |s, v| s.preferred_transcode_video_codec = v),
                )}
                {select_field(
                    "Preferred transcode audio codec in video playback",
                    &p.preferred_transcode_audio_codec,
                    &[("Auto", "Auto"), ("AAC", "AAC"), ("Opus", "Opus"), ("MP3", "MP3")],
                    Some("Select the preferred audio codec to transcode to for video content. If the preferred codec is not supported, the server will use the next best available codec."),
                    upd(prefs, |s, v| s.preferred_transcode_audio_codec = v),
                )}

                <h2 class="jf-settings-section-title">{"Audio Advanced"}</h2>
                {select_field(
                    "Audio Normalization",
                    &p.audio_normalization,
                    &[("Track Gain", "Track Gain"), ("Album Gain", "Album Gain"), ("None", "None")],
                    Some("Track gain - adjusts the volume of each track so they playback with the same loudness. Album gain - adjusts the volume of all the tracks in an album only, keeping the album's dynamic range."),
                    upd(prefs, |s, v| s.audio_normalization = v),
                )}
                {checkbox_field(
                    "Always remux FLAC audio files",
                    p.always_remux_flac,
                    Some("If you have files that your browser rejects to play or where it inaccurately calculates timestamps, enable this as a workaround."),
                    upd_bool(prefs, |s, v| s.always_remux_flac = v),
                )}
                {checkbox_field(
                    "Always remux MP3 audio files",
                    p.always_remux_mp3,
                    Some("If you have files that your browser inaccurately calculates timestamps, enable this as a workaround."),
                    upd_bool(prefs, |s, v| s.always_remux_mp3 = v),
                )}

                <button type="submit" class="jf-btn jf-btn-primary jf-save-full" disabled={saving}>
                    {if saving { "Saving..." } else { "Save" }}
                </button>
            </form>
        </div>
    }
}

fn render_subtitles(
    prefs: &UseStateHandle<UserPreferences>,
    show_preview: &UseStateHandle<bool>,
    saving: bool,
    on_save: Callback<SubmitEvent>,
) -> Html {
    let p = (**prefs).clone();
    let preview_size = compute_cue_size_css(&p);
    let preview_weight = if p.subtitle_text_weight == "Bold" {
        "700"
    } else {
        "400"
    };
    let preview_font = match p.subtitle_font.as_str() {
        "Sans-serif" => "Arial, Helvetica, sans-serif",
        "Serif" => "Georgia, serif",
        "Monospace" | "Typewriter" => "'Courier New', monospace",
        _ => "'Noto Sans', sans-serif",
    };
    let preview_style = format!(
        "font-size:{preview_size};font-weight:{preview_weight};font-family:{preview_font};color:{};",
        p.subtitle_text_color
    );
    let preview_box_align = if p.subtitle_position.eq_ignore_ascii_case("Top") {
        "align-items:flex-start;padding-top:14px;"
    } else {
        "align-items:flex-end;padding-bottom:14px;"
    };

    html! {
        <div class="jf-settings-page">
            <form class="jf-settings-form" onsubmit={on_save}>
                <h2 class="jf-settings-section-title">{"Subtitles"}</h2>
                {select_field(
                    "Preferred subtitle language",
                    &p.subtitle_language,
                    LANGUAGES,
                    None,
                    upd(prefs, |s, v| s.subtitle_language = v),
                )}
                {select_field(
                    "Subtitle mode",
                    &p.subtitle_mode,
                    &[
                        ("Default", "Default"),
                        ("Always", "Always play subtitles"),
                        ("OnlyForced", "Only forced subtitles"),
                        ("None", "No subtitles"),
                        ("Smart", "Smart"),
                    ],
                    Some("Subtitles are loaded based on the default and forced flags in the embedded metadata. Language preferences are considered when multiple options are available."),
                    upd(prefs, |s, v| s.subtitle_mode = v),
                )}
                {select_field(
                    "Burn subtitles",
                    &p.burn_subtitles,
                    &[
                        ("Auto", "Auto"),
                        ("All complex formats", "All complex formats"),
                        ("Only image formats", "Only image formats"),
                        ("Always", "Always"),
                        ("None", "None"),
                    ],
                    Some("Determine if the server should burn in subtitles. Avoiding this will greatly improve performance. Select Auto to burn image based formats (VobSub, PGS, SUB, IDX, etc.) and certain ASS or SSA subtitles."),
                    upd(prefs, |s, v| s.burn_subtitles = v),
                )}
                {checkbox_field(
                    "Experimental PGS and VobSub subtitle rendering",
                    p.experimental_pgs_vobsub,
                    Some("Determine if the client should render PGS and VobSub subtitles instead of using burned in subtitles. This can avoid server-side transcoding in exchange of client-side rendering performance."),
                    upd_bool(prefs, |s, v| s.experimental_pgs_vobsub = v),
                )}
                {checkbox_field(
                    "Always burn in subtitle when transcoding",
                    p.always_burn_when_transcoding,
                    Some("Burn in all subtitles when transcoding is triggered. This ensures subtitle synchronization after transcoding at the cost of reduced transcoding speed."),
                    upd_bool(prefs, |s, v| s.always_burn_when_transcoding = v),
                )}

                <h2 class="jf-settings-section-title">{"Subtitle Appearance"}</h2>
                <div class="jf-sub-appearance-banner">
                    {"These settings affect subtitles on this device"}
                </div>
                <div class="jf-field-help" style="margin-bottom:14px;">
                    {"Following settings do not apply to the graphical subtitles mentioned above or ASS/SSA subtitles that embed their own styles."}
                    <br />
                    {"These settings also apply to any Google Cast playback started by this device."}
                </div>

                {select_field(
                    "Subtitle styling",
                    &p.subtitle_styling,
                    &[("Auto", "Auto"), ("Native", "Native"), ("Custom", "Custom")],
                    Some("This mode will automatically switch between the native and custom subtitle styling mechanisms based on your device type."),
                    upd(prefs, |s, v| s.subtitle_styling = v),
                )}
                {select_field(
                    "Text size",
                    &p.subtitle_text_size,
                    &[
                        ("Smaller", "Smaller"),
                        ("Small", "Small"),
                        ("Normal", "Normal"),
                        ("Large", "Large"),
                        ("Larger", "Larger"),
                        ("Extra Large", "Extra Large"),
                    ],
                    None,
                    upd(prefs, |s, v| s.subtitle_text_size = v),
                )}
                <div class="jf-field">
                    <label>{format!("Minimum font size ({}px)", p.subtitle_min_size_px)}</label>
                    <input
                        type="range"
                        class="jf-range"
                        style="width:100%;"
                        min="8"
                        max="72"
                        step="1"
                        value={p.subtitle_min_size_px.to_string()}
                        oninput={Callback::from({
                            let prefs = prefs.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                if let Ok(v) = i.value().parse::<u32>() {
                                    let clamped = v.clamp(8, 72);
                                    let mut next = (*prefs).clone();
                                    next.subtitle_min_size_px = clamped;
                                    if next.subtitle_max_size_px < clamped {
                                        next.subtitle_max_size_px = clamped;
                                    }
                                    prefs.set(next);
                                }
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Lower bound for responsive subtitle text size (8px–72px)."}</div>
                </div>
                <div class="jf-field">
                    <label>{format!("Maximum font size ({}px)", p.subtitle_max_size_px)}</label>
                    <input
                        type="range"
                        class="jf-range"
                        style="width:100%;"
                        min="10"
                        max="96"
                        step="1"
                        value={p.subtitle_max_size_px.to_string()}
                        oninput={Callback::from({
                            let prefs = prefs.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                if let Ok(v) = i.value().parse::<u32>() {
                                    let clamped = v.clamp(10, 96);
                                    let mut next = (*prefs).clone();
                                    next.subtitle_max_size_px = clamped;
                                    if next.subtitle_min_size_px > clamped {
                                        next.subtitle_min_size_px = clamped;
                                    }
                                    prefs.set(next);
                                }
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Upper bound for responsive subtitle text size (10px–96px)."}</div>
                </div>
                {select_field(
                    "Position",
                    &p.subtitle_position,
                    &[("Bottom", "Bottom"), ("Top", "Top")],
                    Some("Place subtitles at the top or bottom of the video player."),
                    upd(prefs, |s, v| s.subtitle_position = v),
                )}
                {select_field(
                    "Text weight",
                    &p.subtitle_text_weight,
                    &[("Normal", "Normal"), ("Bold", "Bold")],
                    None,
                    upd(prefs, |s, v| s.subtitle_text_weight = v),
                )}
                {select_field(
                    "Font",
                    &p.subtitle_font,
                    &[
                        ("Default", "Default"),
                        ("Sans-serif", "Sans-serif"),
                        ("Serif", "Serif"),
                        ("Monospace", "Monospace"),
                        ("Typewriter", "Typewriter"),
                    ],
                    None,
                    upd(prefs, |s, v| s.subtitle_font = v),
                )}
                <div class="jf-field">
                    <label>{"Text color"}</label>
                    <input
                        type="color"
                        class="jf-color-bar"
                        value={p.subtitle_text_color.clone()}
                        oninput={Callback::from({
                            let prefs = prefs.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                let mut next = (*prefs).clone();
                                next.subtitle_text_color = i.value();
                                prefs.set(next);
                            }
                        })}
                    />
                </div>
                {select_field(
                    "Drop shadow",
                    &p.subtitle_drop_shadow,
                    &[
                        ("Drop Shadow", "Drop Shadow"),
                        ("Raised", "Raised"),
                        ("Depressed", "Depressed"),
                        ("Uniform", "Uniform"),
                        ("None", "None"),
                    ],
                    None,
                    upd(prefs, |s, v| s.subtitle_drop_shadow = v),
                )}
                <div class="jf-field">
                    <label>{format!("Vertical position ({})", p.subtitle_vertical_position)}</label>
                    <input
                        type="range"
                        class="jf-range"
                        style="width:100%;"
                        min="-10"
                        max="10"
                        step="1"
                        value={p.subtitle_vertical_position.to_string()}
                        oninput={Callback::from({
                            let prefs = prefs.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                if let Ok(v) = i.value().parse::<i32>() {
                                    let mut next = (*prefs).clone();
                                    next.subtitle_vertical_position = v;
                                    prefs.set(next);
                                }
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Line number where text appears. Positive numbers indicate top down. Negative numbers indicate bottom up."}</div>
                </div>
                {checkbox_field(
                    "Preview",
                    **show_preview,
                    None,
                    Callback::from({
                        let show_preview = show_preview.clone();
                        move |v: bool| show_preview.set(v)
                    }),
                )}
                {
                    if **show_preview {
                        html! {
                            <div class="jf-sub-preview-box" style={preview_box_align}>
                                <span style={preview_style}>{"Sample subtitle text preview"}</span>
                            </div>
                        }
                    } else {
                        html! {}
                    }
                }

                <button type="submit" class="jf-btn jf-btn-primary jf-save-full" disabled={saving}>
                    {if saving { "Saving..." } else { "Save" }}
                </button>
            </form>
        </div>
    }
}

fn render_controls(
    prefs: &UseStateHandle<UserPreferences>,
    saving: bool,
    on_save: Callback<SubmitEvent>,
) -> Html {
    let p = (**prefs).clone();
    html! {
        <div class="jf-settings-page">
            <form class="jf-settings-form" onsubmit={on_save}>
                <h2 class="jf-settings-section-title">{"Controls"}</h2>
                {checkbox_field(
                    "Enable Gamepad",
                    p.enable_gamepad,
                    Some("Listen for input from any connected controllers. (Requires: 'TV' Display Mode) Changes will take effect after manually reloading the web client."),
                    upd_bool(prefs, |s, v| s.enable_gamepad = v),
                )}
                <button type="submit" class="jf-btn jf-btn-primary jf-save-full" disabled={saving}>
                    {if saving { "Saving..." } else { "Save" }}
                </button>
            </form>
        </div>
    }
}

#[derive(Properties, PartialEq)]
pub struct QuickConnectProps {
    pub auth: SessionAuth,
    pub on_toast: Callback<String>,
}

#[function_component(QuickConnectView)]
pub fn quick_connect_view(props: &QuickConnectProps) -> Html {
    let code = use_state(String::new);
    let busy = use_state(|| false);

    let on_submit = {
        let auth = props.auth.clone();
        let code = code.clone();
        let busy = busy.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let trimmed = code.trim().to_string();
            if trimmed.is_empty() {
                on_toast.emit("Enter a Quick Connect code".to_string());
                return;
            }
            let auth = auth.clone();
            let code = code.clone();
            let busy = busy.clone();
            let on_toast = on_toast.clone();
            busy.set(true);
            spawn_local(async move {
                let url = format!("/QuickConnect/Authorize?code={trimmed}");
                match api::post_empty(&url, Some(&auth.token), None).await {
                    Ok(()) => {
                        code.set(String::new());
                        on_toast.emit("Quick Connect device authorized".to_string());
                    }
                    Err(err) => on_toast.emit(format!("Authorization failed: {err}")),
                }
                busy.set(false);
            });
        })
    };

    html! {
        <div class="jf-settings-page">
            <form class="jf-settings-form" onsubmit={on_submit}>
                <h2 class="jf-settings-section-title">{"Quick Connect"}</h2>
                <div class="jf-field">
                    <label>{"Quick Connect code"}</label>
                    <input
                        class="jf-input"
                        placeholder="Enter the code shown on your device"
                        value={(*code).clone()}
                        oninput={Callback::from({
                            let code = code.clone();
                            move |e: InputEvent| {
                                let i: HtmlInputElement = e.target_unchecked_into();
                                code.set(i.value());
                            }
                        })}
                    />
                    <div class="jf-field-help">{"Enter the 6-digit Quick Connect code displayed on the device you want to sign in."}</div>
                </div>
                <button type="submit" class="jf-btn jf-btn-primary jf-save-full" disabled={*busy}>
                    {if *busy { "Authorizing..." } else { "Authorize" }}
                </button>
            </form>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_preferences_defaults_and_json_roundtrip() {
        let mut prefs = UserPreferences {
            theme: "Purple Haze".into(),
            custom_css: "body { opacity: 0.99; }".into(),
            hide_watched_in_latest: false,
            skip_forward_secs: 15,
            skip_back_secs: 5,
            play_next_episode_auto: false,
            subtitle_language: "hun".into(),
            subtitle_mode: "Always".into(),
            subtitle_text_size: "Large".into(),
            subtitle_text_weight: "Bold".into(),
            subtitle_vertical_position: -4,
            enable_gamepad: true,
            ..Default::default()
        };
        prefs.home_sections[0] = "resume".into();

        let json = serde_json::to_string(&prefs).expect("serialize UserPreferences");
        let parsed: UserPreferences =
            serde_json::from_str(&json).expect("deserialize UserPreferences");
        assert_eq!(parsed, prefs);

        // Partial JSON forward-compatibility via #[serde(default)]
        let partial: UserPreferences =
            serde_json::from_str(r#"{"theme":"Blue Radiance","skip_forward_secs":60}"#)
                .expect("partial deserialize");
        assert_eq!(partial.theme, "Blue Radiance");
        assert_eq!(partial.skip_forward_secs, 60);
        assert_eq!(partial.home_sections.len(), 10);
        assert_eq!(partial.subtitle_min_size_px, 14);
        assert_eq!(partial.subtitle_max_size_px, 36);
        assert_eq!(partial.subtitle_position, "Bottom");
        assert_eq!(compute_cue_size_css(&partial), "clamp(14px, 2.6vw, 36px)");

        let mut custom = partial.clone();
        custom.subtitle_text_size = "Large".into();
        custom.subtitle_min_size_px = 18;
        custom.subtitle_max_size_px = 42;
        custom.subtitle_position = "Top".into();
        assert_eq!(compute_cue_size_css(&custom), "clamp(18px, 3.2vw, 42px)");

        assert!(LANGUAGES.iter().any(|(code, _)| *code == "hun"));
        assert!(HOME_SECTION_OPTIONS.iter().any(|(k, _)| *k == "nextup"));
    }
}
