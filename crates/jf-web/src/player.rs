use gloo_timers::callback::Interval;
use serde_json::json;
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlVideoElement};
use yew::prelude::*;

use crate::api;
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
            PlayMode::Transcode720p => "Transcode 720p",
            PlayMode::Transcode480p => "Transcode 480p",
            PlayMode::DirectPlay => "Direct Play",
        }
    }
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
    let show_cc_menu = use_state(|| false);
    let show_gear_menu = use_state(|| false);
    let osd_visible = use_state(|| true);

    // Fetch full PlaybackInfo on mount to get complete stream list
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

    let header_title = match (&props.item.series_name, props.item.episode_code()) {
        (Some(series), Some(code)) => format!("{series} - {code} - {}", props.item.name),
        _ => props.item.name.clone(),
    };

    let remaining = (*duration_secs - *current_time).max(0.0);
    let osd_cls = if *osd_visible { "" } else { "jf-osd-hidden" };

    html! {
        <div
            ref={root_ref}
            class="jf-player-root"
            onmousemove={Callback::from({
                let osd_visible = osd_visible.clone();
                move |_| osd_visible.set(true)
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
                onclick={toggle_play.clone()}
            >
                {
                    if let Some(sub) = &active_subtitle {
                        let sub_url = format!(
                            "/Videos/{}/{}/Subtitles/{}/Stream.vtt?api_key={}",
                            props.item.id, props.item.id, sub.index, props.auth.token
                        );
                        html! {
                            <track
                                key={sub.index}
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
                <button class="jf-osd-title-btn" onclick={on_back}>
                    <span>{"←"}</span>
                    <span>{header_title}</span>
                </button>
                <div style="font-size:12px;color:#b8b8b8;">{mode.label()}</div>
            </div>

            {
                if *show_cc_menu {
                    html! {
                        <div class="jf-popover">
                            <div class="jf-popover-title">{"Subtitles"}</div>
                            <button
                                class={classes!("jf-popover-item", subtitle_idx.is_none().then_some("selected"))}
                                onclick={Callback::from({
                                    let subtitle_idx = subtitle_idx.clone();
                                    let show_cc_menu = show_cc_menu.clone();
                                    move |_| {
                                        subtitle_idx.set(None);
                                        show_cc_menu.set(false);
                                    }
                                })}
                            >
                                <span>{"Off"}</span>
                                { if subtitle_idx.is_none() { html! { <span>{"✓"}</span> } } else { html! {} } }
                            </button>
                            {
                                for subtitle_streams.iter().map(|s| {
                                    let idx = s.index;
                                    let selected = *subtitle_idx == Some(idx);
                                    let subtitle_idx = subtitle_idx.clone();
                                    let show_cc_menu = show_cc_menu.clone();
                                    html! {
                                        <button
                                            class={classes!("jf-popover-item", selected.then_some("selected"))}
                                            onclick={Callback::from(move |_| {
                                                subtitle_idx.set(Some(idx));
                                                show_cc_menu.set(false);
                                            })}
                                        >
                                            <span>{s.label()}</span>
                                            { if selected { html! { <span>{"✓"}</span> } } else { html! {} } }
                                        </button>
                                    }
                                })
                            }
                        </div>
                    }
                } else {
                    html! {}
                }
            }

            {
                if *show_gear_menu {
                    let modes = [
                        PlayMode::AutoRemux,
                        PlayMode::Transcode720p,
                        PlayMode::Transcode480p,
                        PlayMode::DirectPlay,
                    ];
                    let speeds = [0.75_f64, 1.0, 1.25, 1.5, 2.0];
                    html! {
                        <div class="jf-popover">
                            <div class="jf-popover-title">{"Quality / Playback Mode"}</div>
                            {
                                for modes.iter().map(|&m| {
                                    let selected = *mode == m;
                                    let mode_st = mode.clone();
                                    let base_offset = base_offset.clone();
                                    let cur = *current_time;
                                    let show_gear_menu = show_gear_menu.clone();
                                    html! {
                                        <button
                                            class={classes!("jf-popover-item", selected.then_some("selected"))}
                                            onclick={Callback::from(move |_| {
                                                mode_st.set(m);
                                                if m != PlayMode::DirectPlay {
                                                    base_offset.set(cur);
                                                }
                                                show_gear_menu.set(false);
                                            })}
                                        >
                                            <span>{m.label()}</span>
                                            { if selected { html! { <span>{"✓"}</span> } } else { html! {} } }
                                        </button>
                                    }
                                })
                            }
                            {
                                if !audio_streams.is_empty() {
                                    html! {
                                        <>
                                            <div class="jf-popover-title" style="margin-top:6px;">{"Audio Track"}</div>
                                            {
                                                for audio_streams.iter().map(|a| {
                                                    let idx = a.index;
                                                    let selected = *audio_idx == Some(idx);
                                                    let audio_idx = audio_idx.clone();
                                                    let base_offset = base_offset.clone();
                                                    let cur = *current_time;
                                                    let show_gear_menu = show_gear_menu.clone();
                                                    html! {
                                                        <button
                                                            class={classes!("jf-popover-item", selected.then_some("selected"))}
                                                            onclick={Callback::from(move |_| {
                                                                audio_idx.set(Some(idx));
                                                                base_offset.set(cur);
                                                                show_gear_menu.set(false);
                                                            })}
                                                        >
                                                            <span>{a.label()}</span>
                                                            { if selected { html! { <span>{"✓"}</span> } } else { html! {} } }
                                                        </button>
                                                    }
                                                })
                                            }
                                        </>
                                    }
                                } else {
                                    html! {}
                                }
                            }
                            <div class="jf-popover-title" style="margin-top:6px;">{"Playback Speed"}</div>
                            {
                                for speeds.iter().map(|&sp| {
                                    let selected = (*playback_rate - sp).abs() < 0.01;
                                    let playback_rate = playback_rate.clone();
                                    let video_ref = video_ref.clone();
                                    let show_gear_menu = show_gear_menu.clone();
                                    html! {
                                        <button
                                            class={classes!("jf-popover-item", selected.then_some("selected"))}
                                            onclick={Callback::from(move |_| {
                                                playback_rate.set(sp);
                                                if let Some(v) = video_ref.cast::<HtmlVideoElement>() {
                                                    v.set_playback_rate(sp);
                                                }
                                                show_gear_menu.set(false);
                                            })}
                                        >
                                            <span>{format!("{sp}x")}</span>
                                            { if selected { html! { <span>{"✓"}</span> } } else { html! {} } }
                                        </button>
                                    }
                                })
                            }
                        </div>
                    }
                } else {
                    html! {}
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
                        <button class="jf-osd-btn" title="Rewind 10s" onclick={on_skip_back}>{"↺"}</button>
                        <button class="jf-osd-btn" title="Play / Pause" onclick={toggle_play}>
                            { if *is_paused { "▶" } else { "⏸" } }
                        </button>
                        <button class="jf-osd-btn" title="Forward 30s" onclick={on_skip_fwd}>{"↻"}</button>
                    </div>
                    <div class="jf-controls-group">
                        <button
                            class={classes!("jf-osd-btn", (*is_fav).then_some("active"))}
                            title="Favorite"
                            onclick={on_toggle_fav}
                        >{"♥"}</button>
                        <button
                            class={classes!("jf-osd-btn", subtitle_idx.is_some().then_some("active"))}
                            title="Subtitles"
                            onclick={Callback::from({
                                let show_cc_menu = show_cc_menu.clone();
                                let show_gear_menu = show_gear_menu.clone();
                                move |_| {
                                    show_gear_menu.set(false);
                                    show_cc_menu.set(!*show_cc_menu);
                                }
                            })}
                        >{"CC"}</button>
                        <button class="jf-osd-btn" title="Mute" onclick={on_toggle_mute}>
                            { if *muted || *volume <= 0.0 { "🔇" } else { "🔊" } }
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
                            class={classes!("jf-osd-btn", (*show_gear_menu).then_some("active"))}
                            title="Settings"
                            onclick={Callback::from({
                                let show_gear_menu = show_gear_menu.clone();
                                let show_cc_menu = show_cc_menu.clone();
                                move |_| {
                                    show_cc_menu.set(false);
                                    show_gear_menu.set(!*show_gear_menu);
                                }
                            })}
                        >{"⚙"}</button>
                        <button class="jf-osd-btn" title="Fullscreen" onclick={on_fullscreen}>{"⛶"}</button>
                    </div>
                </div>
            </div>
        </div>
    }
}
