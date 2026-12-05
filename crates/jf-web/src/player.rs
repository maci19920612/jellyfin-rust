use gloo_timers::callback::{Interval, Timeout};
use serde_json::json;
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlVideoElement, KeyboardEvent};
use yew::prelude::*;

use crate::api;
use crate::icons;
use crate::models::{BaseItemDto, MediaStreamDto, SessionAuth};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMode {
    AutoRemux,
    Transcode720p,
    Transcode480p,
    DirectPlay,
}

impl PlayMode {
    fn label(self) -> &'static str {
        match self {
            PlayMode::AutoRemux => "Auto (Remux / AAC)",
            PlayMode::Transcode720p => "720p - 4 Mbps",
            PlayMode::Transcode480p => "480p - 1.8 Mbps",
            PlayMode::DirectPlay => "Direct Play",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenMenu {
    None,
    Subtitles,
    Audio,
    Settings,
}

#[derive(Properties, PartialEq)]
pub struct PlayerProps {
    pub auth: SessionAuth,
    pub item: BaseItemDto,
    pub initial_audio_index: Option<i32>,
    pub initial_subtitle_index: Option<i32>,
    pub on_close: Callback<()>,
}

fn format_hms(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn format_ends_at(remaining_secs: f64) -> Option<String> {
    if !remaining_secs.is_finite() || remaining_secs <= 0.0 {
        return None;
    }
    let now_ms = js_sys::Date::now();
    let end_ms = now_ms + remaining_secs * 1000.0;
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(end_ms));
    let h24 = d.get_hours();
    let m = d.get_minutes();
    let suffix = if h24 >= 12 { "PM" } else { "AM" };
    let h12 = match h24 % 12 {
        0 => 12,
        n => n,
    };
    Some(format!("Ends at {h12}:{m:02} {suffix}"))
}

fn needs_remux(item: &BaseItemDto, streams: &[MediaStreamDto]) -> bool {
    let container = item
        .container
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let web_container = matches!(container.as_str(), "mp4" | "m4v" | "webm" | "mov");
    if !web_container {
        return true;
    }
    let audio_ok = streams
        .iter()
        .filter(|s| s.stream_type == "Audio")
        .any(|s| {
            matches!(
                s.codec.as_deref().unwrap_or("").to_ascii_lowercase().as_str(),
                "aac" | "mp3" | "opus" | "vorbis" | "flac"
            )
        });
    !audio_ok
}

fn build_stream_url(
    item_id: &str,
    token: &str,
    mode: PlayMode,
    start_secs: f64,
    audio_idx: Option<i32>,
) -> String {
    match mode {
        PlayMode::DirectPlay => format!("/Videos/{item_id}/stream?static=true&api_key={token}"),
        PlayMode::AutoRemux | PlayMode::Transcode720p | PlayMode::Transcode480p => {
            let mut url = format!("/Videos/{item_id}/transcode.mp4?api_key={token}");
            if start_secs > 1.0 {
                let ticks = (start_secs * 10_000_000.0) as i64;
                url.push_str(&format!("&startTimeTicks={ticks}"));
            }
            if let Some(a) = audio_idx {
                url.push_str(&format!("&audioStreamIndex={a}"));
            }
            match mode {
                PlayMode::Transcode720p => url.push_str("&maxHeight=720&videoBitrate=4000000"),
                PlayMode::Transcode480p => url.push_str("&maxHeight=480&videoBitrate=1800000"),
                _ => {}
            }
            url
        }
    }
}

#[function_component(VideoPlayer)]
pub fn video_player(props: &PlayerProps) -> Html {
    let video_ref = use_node_ref();
    let root_ref = use_node_ref();

    let streams = use_state(|| props.item.media_streams.clone());
    let default_mode = if needs_remux(&props.item, &props.item.media_streams) {
        PlayMode::AutoRemux
    } else {
        PlayMode::DirectPlay
    };
    let mode = use_state(|| default_mode);
    let audio_idx = use_state(|| props.initial_audio_index);
    let subtitle_idx = use_state(|| props.initial_subtitle_index);
    let resume_secs = props
        .item
        .user_data
        .as_ref()
        .map(|u| u.playback_position_ticks as f64 / 10_000_000.0)
        .unwrap_or(0.0);
    let base_offset = use_state(|| if resume_secs > 5.0 { resume_secs } else { 0.0 });
    let current_time = use_state(|| *base_offset);
    let duration_secs = use_state(|| {
        props
            .item
            .run_time_ticks
            .map(|t| t as f64 / 10_000_000.0)
            .unwrap_or(0.0)
    });
    let is_paused = use_state(|| false);
    let volume = use_state(|| 1.0_f64);
    let muted = use_state(|| false);
    let playback_rate = use_state(|| 1.0_f64);
    let is_fav = use_state(|| {
        props
            .item
            .user_data
            .as_ref()
            .map(|u| u.is_favorite)
            .unwrap_or(false)
    });
    let open_menu = use_state(|| OpenMenu::None);
    let osd_visible = use_state(|| true);
    let activity_tick = use_state(|| 0u32);

    // Focus root on mount for keyboard shortcuts
    {
        let root_ref = root_ref.clone();
        use_effect_with((), move |_| {
            if let Some(el) = root_ref.cast::<web_sys::HtmlElement>() {
                let _ = el.focus();
            }
            || ()
        });
    }

    // Auto-hide OSD after 3.5s of inactivity while playing & no menu open
    {
        let osd_visible = osd_visible.clone();
        let paused = *is_paused;
        let menu = *open_menu;
        use_effect_with((*activity_tick, paused, menu), move |_| {
            let timer = if !paused && menu == OpenMenu::None {
                Some(Timeout::new(3_500, move || {
                    osd_visible.set(false);
                }))
            } else {
                osd_visible.set(true);
                None
            };
            move || drop(timer)
        });
    }

    // Fetch PlaybackInfo + report playback start
    {
        let auth = props.auth.clone();
        let item_id = props.item.id.clone();
        let streams = streams.clone();
        let duration_secs = duration_secs.clone();
        use_effect_with(item_id.clone(), move |_| {
            spawn_local(async move {
                if let Ok(info) = api::fetch_playback_info(&auth, &item_id).await
                    && let Some(src) = info.media_sources.first()
                {
                    if !src.media_streams.is_empty() {
                        streams.set(src.media_streams.clone());
                    }
                    if let Some(rt) = src.run_time_ticks
                        && rt > 0
                    {
                        duration_secs.set(rt as f64 / 10_000_000.0);
                    }
                }
                let _ = api::post_empty(
                    "/Sessions/Playing",
                    Some(&auth.token),
                    Some(&json!({ "ItemId": item_id, "PositionTicks": 0 })),
                )
                .await;
            });
            || ()
        });
    }

    // Periodic progress reporting every 10s
    {
        let auth = props.auth.clone();
        let item_id = props.item.id.clone();
        let current_time = current_time.clone();
        let is_paused = is_paused.clone();
        use_effect_with(item_id.clone(), move |_| {
            let interval = Interval::new(10_000, move || {
                let auth = auth.clone();
                let item_id = item_id.clone();
                let ticks = (*current_time * 10_000_000.0) as i64;
                let paused = *is_paused;
                spawn_local(async move {
                    let _ = api::post_empty(
                        "/Sessions/Playing/Progress",
                        Some(&auth.token),
                        Some(&json!({
                            "ItemId": item_id,
                            "PositionTicks": ticks,
                            "IsPaused": paused
                        })),
                    )
                    .await;
                });
            });
            move || drop(interval)
        });
    }

    let stream_url = build_stream_url(
        &props.item.id,
        &props.auth.token,
        *mode,
        *base_offset,
        *audio_idx,
    );

    let subtitle_streams: Vec<MediaStreamDto> = streams
        .iter()
        .filter(|s| s.stream_type == "Subtitle")
        .cloned()
        .collect();
    let audio_streams: Vec<MediaStreamDto> = streams
        .iter()
        .filter(|s| s.stream_type == "Audio")
        .cloned()
        .collect();

    let active_subtitle = (*subtitle_idx).and_then(|idx| {
        subtitle_streams
            .iter()
            .find(|s| s.index == idx)
            .cloned()
    });

    let on_timeupdate = {
        let video_ref = video_ref.clone();
        let current_time = current_time.clone();
        let duration_secs = duration_secs.clone();
        let base = *base_offset;
        let cur_mode = *mode;
        Callback::from(move |_| {
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                let t = v.current_time();
                let total = if cur_mode == PlayMode::DirectPlay {
                    let d = v.duration();
                    if d.is_finite() && d > 0.0 {
                        duration_secs.set(d);
                    }
                    t
                } else {
                    base + t
                };
                current_time.set(total);
            }
        })
    };

    let toggle_play = {
        let video_ref = video_ref.clone();
        let is_paused = is_paused.clone();
        Callback::from(move |_| {
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                if v.paused() {
                    let _ = v.play();
                    is_paused.set(false);
                } else {
                    let _ = v.pause();
                    is_paused.set(true);
                }
            }
        })
    };

    let seek_to = {
        let video_ref = video_ref.clone();
        let base_offset = base_offset.clone();
        let current_time = current_time.clone();
        let cur_mode = *mode;
        let max_dur = *duration_secs;
        Callback::from(move |target: f64| {
            let clamped = target.clamp(0.0, if max_dur > 0.0 { max_dur } else { target });
            current_time.set(clamped);
            if cur_mode == PlayMode::DirectPlay {
                if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                    v.set_current_time(clamped);
                }
            } else {
                base_offset.set(clamped);
            }
        })
    };

    let on_scrubber_change = {
        let seek_to = seek_to.clone();
        Callback::from(move |e: Event| {
            let input: HtmlInputElement = e.target_unchecked_into();
            if let Ok(val) = input.value().parse::<f64>() {
                seek_to.emit(val);
            }
        })
    };

    let on_skip_back = {
        let seek_to = seek_to.clone();
        let cur = *current_time;
        Callback::from(move |_| seek_to.emit((cur - 10.0).max(0.0)))
    };

    let on_skip_fwd = {
        let seek_to = seek_to.clone();
        let cur = *current_time;
        Callback::from(move |_| seek_to.emit(cur + 30.0))
    };

    let on_volume_input = {
        let video_ref = video_ref.clone();
        let volume = volume.clone();
        let muted = muted.clone();
        Callback::from(move |e: InputEvent| {
            let input: HtmlInputElement = e.target_unchecked_into();
            if let Ok(val) = input.value().parse::<f64>() {
                volume.set(val);
                muted.set(val <= 0.0);
                if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                    v.set_volume(val);
                    v.set_muted(val <= 0.0);
                }
            }
        })
    };

    let on_toggle_mute = {
        let video_ref = video_ref.clone();
        let muted = muted.clone();
        Callback::from(move |_| {
            let next = !*muted;
            muted.set(next);
            if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                v.set_muted(next);
            }
        })
    };

    let on_toggle_fav = {
        let auth = props.auth.clone();
        let item_id = props.item.id.clone();
        let is_fav = is_fav.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let item_id = item_id.clone();
            let cur = *is_fav;
            is_fav.set(!cur);
            spawn_local(async move {
                let _ = api::toggle_favorite(&auth, &item_id, cur).await;
            });
        })
    };

    let on_fullscreen = {
        let root_ref = root_ref.clone();
        Callback::from(move |_| {
            let doc = gloo_utils::document();
            if doc.fullscreen_element().is_some() {
                doc.exit_fullscreen();
            } else if let Some(el) = root_ref.cast::<web_sys::Element>() {
                let _ = el.request_fullscreen();
            }
        })
    };

    let on_back = {
        let auth = props.auth.clone();
        let item_id = props.item.id.clone();
        let ticks = (*current_time * 10_000_000.0) as i64;
        let on_close = props.on_close.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let item_id = item_id.clone();
            spawn_local(async move {
                let _ = api::post_empty(
                    "/Sessions/Playing/Stopped",
                    Some(&auth.token),
                    Some(&json!({ "ItemId": item_id, "PositionTicks": ticks })),
                )
                .await;
            });
            on_close.emit(());
        })
    };

    let on_keydown = {
        let toggle_play = toggle_play.clone();
        let on_skip_back = on_skip_back.clone();
        let on_skip_fwd = on_skip_fwd.clone();
        let on_toggle_mute = on_toggle_mute.clone();
        let on_fullscreen = on_fullscreen.clone();
        let on_back = on_back.clone();
        let open_menu = open_menu.clone();
        let osd_visible = osd_visible.clone();
        let activity_tick = activity_tick.clone();
        Callback::from(move |e: KeyboardEvent| {
            osd_visible.set(true);
            activity_tick.set(*activity_tick + 1);
            match e.key().as_str() {
                " " | "k" | "K" => {
                    e.prevent_default();
                    toggle_play.emit(());
                }
                "ArrowLeft" | "j" | "J" => {
                    e.prevent_default();
                    on_skip_back.emit(());
                }
                "ArrowRight" | "l" | "L" => {
                    e.prevent_default();
                    on_skip_fwd.emit(());
                }
                "m" | "M" => {
                    e.prevent_default();
                    on_toggle_mute.emit(());
                }
                "f" | "F" => {
                    e.prevent_default();
                    on_fullscreen.emit(());
                }
                "Escape" => {
                    if *open_menu != OpenMenu::None {
                        open_menu.set(OpenMenu::None);
                    } else {
                        on_back.emit(());
                    }
                }
                _ => {}
            }
        })
    };

    let header_title = match (&props.item.series_name, props.item.episode_code()) {
        (Some(series), Some(code)) => format!("{series} - {code} - {}", props.item.name),
        _ => props.item.name.clone(),
    };

    let remaining = (*duration_secs - *current_time).max(0.0);
    let ends_at = format_ends_at(remaining);
    let osd_cls = if *osd_visible { "" } else { "jf-osd-hidden" };

    html! {
        <div
            ref={root_ref}
            class="jf-player-root"
            tabindex="0"
            onkeydown={on_keydown}
            onmousemove={Callback::from({
                let osd_visible = osd_visible.clone();
                let activity_tick = activity_tick.clone();
                move |_| {
                    osd_visible.set(true);
                    activity_tick.set(*activity_tick + 1);
                }
            })}
        >
            <video
                ref={video_ref.clone()}
                key={stream_url.clone()}
                class="jf-player-video"
                src={stream_url}
                autoplay=true
                playsinline=true
                ontimeupdate={on_timeupdate}
                onplay={Callback::from({
                    let is_paused = is_paused.clone();
                    move |_| is_paused.set(false)
                })}
                onpause={Callback::from({
                    let is_paused = is_paused.clone();
                    move |_| is_paused.set(true)
                })}
                onclick={Callback::from({
                    let toggle_play = toggle_play.clone();
                    let open_menu = open_menu.clone();
                    move |_| {
                        if *open_menu != OpenMenu::None {
                            open_menu.set(OpenMenu::None);
                        } else {
                            toggle_play.emit(());
                        }
                    }
                })}
            >
                {
                    if let Some(sub) = &active_subtitle {
                        let start_ticks = if *mode != PlayMode::DirectPlay && *base_offset > 1.0 {
                            Some((*base_offset * 10_000_000.0) as i64)
                        } else {
                            None
                        };
                        let mut sub_url = format!(
                            "/Videos/{}/{}/Subtitles/{}/Stream.vtt?api_key={}",
                            props.item.id, props.item.id, sub.index, props.auth.token
                        );
                        if let Some(ticks) = start_ticks {
                            sub_url.push_str(&format!("&startTimeTicks={ticks}"));
                        }
                        let track_key = format!("{}:{}", sub.index, start_ticks.unwrap_or(0));
                        html! {
                            <track
                                key={track_key}
                                kind="subtitles"
                                label={sub.label()}
                                srclang={sub.language.clone().unwrap_or_else(|| "en".to_string())}
                                src={sub_url}
                                default=true
                            />
                        }
                    } else {
                        html! {}
                    }
                }
            </video>

            <div class={classes!("jf-osd-top", osd_cls)}>
                <button class="jf-osd-title-btn" onclick={Callback::from({
                    let on_back = on_back.clone();
                    move |_| on_back.emit(())
                })}>
                    {icons::arrow_back(22)}
                    <span>{header_title}</span>
                </button>
                <div style="font-size:12px;color:rgba(255,255,255,0.72);">{mode.label()}</div>
            </div>

            {
                match *open_menu {
                    OpenMenu::Subtitles => html! {
                        <div class="jf-popover">
                            <div class="jf-popover-title">{"Subtitles"}</div>
                            <button
                                class={classes!("jf-popover-item", subtitle_idx.is_none().then_some("selected"))}
                                onclick={Callback::from({
                                    let subtitle_idx = subtitle_idx.clone();
                                    let open_menu = open_menu.clone();
                                    move |_| {
                                        subtitle_idx.set(None);
                                        open_menu.set(OpenMenu::None);
                                    }
                                })}
                            >
                                <span>{"Off"}</span>
                                { if subtitle_idx.is_none() { icons::check(16) } else { html! {} } }
                            </button>
                            {
                                for subtitle_streams.iter().map(|s| {
                                    let idx = s.index;
                                    let selected = *subtitle_idx == Some(idx);
                                    let subtitle_idx = subtitle_idx.clone();
                                    let open_menu = open_menu.clone();
                                    html! {
                                        <button
                                            class={classes!("jf-popover-item", selected.then_some("selected"))}
                                            onclick={Callback::from(move |_| {
                                                subtitle_idx.set(Some(idx));
                                                open_menu.set(OpenMenu::None);
                                            })}
                                        >
                                            <span>{s.label()}</span>
                                            { if selected { icons::check(16) } else { html! {} } }
                                        </button>
                                    }
                                })
                            }
                        </div>
                    },
                    OpenMenu::Audio => html! {
                        <div class="jf-popover">
                            <div class="jf-popover-title">{"Audio"}</div>
                            {
                                for audio_streams.iter().map(|a| {
                                    let idx = a.index;
                                    let selected = *audio_idx == Some(idx)
                                        || (audio_idx.is_none() && audio_streams.first().map(|f| f.index) == Some(idx));
                                    let audio_idx = audio_idx.clone();
                                    let base_offset = base_offset.clone();
                                    let cur = *current_time;
                                    let open_menu = open_menu.clone();
                                    html! {
                                        <button
                                            class={classes!("jf-popover-item", selected.then_some("selected"))}
                                            onclick={Callback::from(move |_| {
                                                audio_idx.set(Some(idx));
                                                base_offset.set(cur);
                                                open_menu.set(OpenMenu::None);
                                            })}
                                        >
                                            <span>{a.label()}</span>
                                            { if selected { icons::check(16) } else { html! {} } }
                                        </button>
                                    }
                                })
                            }
                        </div>
                    },
                    OpenMenu::Settings => {
                        let modes = [
                            PlayMode::AutoRemux,
                            PlayMode::Transcode720p,
                            PlayMode::Transcode480p,
                            PlayMode::DirectPlay,
                        ];
                        let speeds = [0.75_f64, 1.0, 1.25, 1.5, 2.0];
                        html! {
                            <div class="jf-popover">
                                <div class="jf-popover-title">{"Quality"}</div>
                                {
                                    for modes.iter().map(|&m| {
                                        let selected = *mode == m;
                                        let mode_st = mode.clone();
                                        let base_offset = base_offset.clone();
                                        let cur = *current_time;
                                        let open_menu = open_menu.clone();
                                        html! {
                                            <button
                                                class={classes!("jf-popover-item", selected.then_some("selected"))}
                                                onclick={Callback::from(move |_| {
                                                    mode_st.set(m);
                                                    if m != PlayMode::DirectPlay {
                                                        base_offset.set(cur);
                                                    }
                                                    open_menu.set(OpenMenu::None);
                                                })}
                                            >
                                                <span>{m.label()}</span>
                                                { if selected { icons::check(16) } else { html! {} } }
                                            </button>
                                        }
                                    })
                                }
                                <div class="jf-popover-title" style="margin-top:6px;">{"Playback Speed"}</div>
                                {
                                    for speeds.iter().map(|&sp| {
                                        let selected = (*playback_rate - sp).abs() < 0.01;
                                        let playback_rate = playback_rate.clone();
                                        let video_ref = video_ref.clone();
                                        let open_menu = open_menu.clone();
                                        html! {
                                            <button
                                                class={classes!("jf-popover-item", selected.then_some("selected"))}
                                                onclick={Callback::from(move |_| {
                                                    playback_rate.set(sp);
                                                    if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                                                        v.set_playback_rate(sp);
                                                    }
                                                    open_menu.set(OpenMenu::None);
                                                })}
                                            >
                                                <span>{format!("{sp}x")}</span>
                                                { if selected { icons::check(16) } else { html! {} } }
                                            </button>
                                        }
                                    })
                                }
                            </div>
                        }
                    }
                    OpenMenu::None => html! {},
                }
            }

            <div class={classes!("jf-osd-bottom", osd_cls)}>
                <div class="jf-scrubber-row">
                    <span class="jf-time-label">{format_hms(*current_time)}</span>
                    <input
                        type="range"
                        class="jf-range"
                        min="0"
                        max={duration_secs.max(1.0).to_string()}
                        step="1"
                        value={current_time.to_string()}
                        onchange={on_scrubber_change}
                    />
                    <span class="jf-time-label right">{format!("-{}", format_hms(remaining))}</span>
                </div>
                <div class="jf-controls-row">
                    <div class="jf-controls-group">
                        <button class="jf-osd-btn" title="Restart" onclick={Callback::from({
                            let seek_to = seek_to.clone();
                            move |_| seek_to.emit(0.0)
                        })}>{icons::skip_previous(22)}</button>
                        <button class="jf-osd-btn" title="Rewind 10s (J)" onclick={Callback::from({
                            let on_skip_back = on_skip_back.clone();
                            move |_| on_skip_back.emit(())
                        })}>{icons::fast_rewind(22)}</button>
                        <button class="jf-osd-btn" title="Play / Pause (Space)" onclick={Callback::from({
                            let toggle_play = toggle_play.clone();
                            move |_| toggle_play.emit(())
                        })}>
                            { if *is_paused { icons::play_arrow(26) } else { icons::pause(26) } }
                        </button>
                        <button class="jf-osd-btn" title="Fast Forward 30s (L)" onclick={Callback::from({
                            let on_skip_fwd = on_skip_fwd.clone();
                            move |_| on_skip_fwd.emit(())
                        })}>{icons::fast_forward(22)}</button>
                        {
                            if let Some(txt) = ends_at {
                                html! { <span class="jf-ends-at">{txt}</span> }
                            } else {
                                html! {}
                            }
                        }
                    </div>
                    <div class="jf-controls-group">
                        <button
                            class={classes!("jf-osd-btn", (*is_fav).then_some("fav"))}
                            title="Favorite"
                            onclick={on_toggle_fav}
                        >{icons::favorite(20)}</button>
                        {
                            if !subtitle_streams.is_empty() {
                                html! {
                                    <button
                                        class={classes!("jf-osd-btn", (subtitle_idx.is_some() || *open_menu == OpenMenu::Subtitles).then_some("active"))}
                                        title="Subtitles"
                                        onclick={Callback::from({
                                            let open_menu = open_menu.clone();
                                            move |_| open_menu.set(if *open_menu == OpenMenu::Subtitles { OpenMenu::None } else { OpenMenu::Subtitles })
                                        })}
                                    >{icons::closed_caption(22)}</button>
                                }
                            } else {
                                html! {}
                            }
                        }
                        {
                            if !audio_streams.is_empty() {
                                html! {
                                    <button
                                        class={classes!("jf-osd-btn", (*open_menu == OpenMenu::Audio).then_some("active"))}
                                        title="Audio Track"
                                        onclick={Callback::from({
                                            let open_menu = open_menu.clone();
                                            move |_| open_menu.set(if *open_menu == OpenMenu::Audio { OpenMenu::None } else { OpenMenu::Audio })
                                        })}
                                    >{icons::audiotrack(22)}</button>
                                }
                            } else {
                                html! {}
                            }
                        }
                        <button class="jf-osd-btn" title="Mute (M)" onclick={Callback::from({
                            let on_toggle_mute = on_toggle_mute.clone();
                            move |_| on_toggle_mute.emit(())
                        })}>
                            { if *muted || *volume <= 0.0 { icons::volume_off(22) } else { icons::volume_up(22) } }
                        </button>
                        <input
                            type="range"
                            class="jf-range jf-vol-slider"
                            min="0"
                            max="1"
                            step="0.05"
                            value={if *muted { "0".to_string() } else { volume.to_string() }}
                            oninput={on_volume_input}
                        />
                        <button
                            class={classes!("jf-osd-btn", (*open_menu == OpenMenu::Settings).then_some("active"))}
                            title="Settings"
                            onclick={Callback::from({
                                let open_menu = open_menu.clone();
                                move |_| open_menu.set(if *open_menu == OpenMenu::Settings { OpenMenu::None } else { OpenMenu::Settings })
                            })}
                        >{icons::settings(20)}</button>
                        <button class="jf-osd-btn" title="Fullscreen (F)" onclick={Callback::from({
                            let on_fullscreen = on_fullscreen.clone();
                            move |_| on_fullscreen.emit(())
                        })}>{icons::fullscreen(22)}</button>
                    </div>
                </div>
            </div>
        </div>
    }
}
