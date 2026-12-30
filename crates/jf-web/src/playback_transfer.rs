//! Moves a playback from another device of the user to this browser, with Jellyfin's own calls:
//! the session list and the playback commands. The home page offers what plays elsewhere.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gloo_events::EventListener;
use gloo_timers::callback::{Interval, Timeout};
use serde::Deserialize;
use wasm_bindgen_futures::spawn_local;
use yew::prelude::*;

use crate::api;
use crate::models::{BaseItemDto, SessionAuth};
use crate::playback_reports::TICKS_PER_SEC;
use crate::server_socket::{ServerMessage, ServerSocket, SocketEvent};

/// Subscribes to the sessions: at once, and then after every change, once a second at most. It must
/// be the first message on the socket, so that the server doesn't take it for a player's.
const WATCH_SESSIONS: &str = r#"{"MessageType":"SessionsStart","Data":"0,1000"}"#;
/// How long the server has to send the sessions before the home page asks for them itself.
const PUSH_WAIT_MS: u32 = 3_000;
/// How often it asks then.
const ASK_MS: u32 = 10_000;
/// How often a device that was asked for something is looked at.
const POLL_MS: u32 = 80;
/// How long a connected device has to say where it is. It takes one round trip each way; after
/// this its last report counts, which is at most ten seconds old.
const PAUSE_WAIT_MS: f64 = 1_500.0;
/// How long a session may play nothing before it has ended: between two episodes, or two streams.
const BETWEEN_WAIT_MS: f64 = 1_000.0;
/// How long a transcode on the other device may take to end, which counts against the user's limit.
const STOP_WAIT_MS: f64 = 1_000.0;
/// A device that stands within this much of a place stands at the same place.
const SAME_PLACE_TICKS: i64 = 10_000_000;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct SessionInfo {
    id: String,
    user_id: String,
    device_id: String,
    device_name: String,
    /// Whether it takes commands now.
    supports_remote_control: bool,
    play_state: PlayState,
    now_playing_item: Option<BaseItemDto>,
    last_playback_check_in: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct PlayState {
    position_ticks: Option<i64>,
    is_paused: bool,
    audio_stream_index: Option<i32>,
    subtitle_stream_index: Option<i32>,
    media_source_id: Option<String>,
    play_method: Option<String>,
}

/// What another device of the user plays, as it last told the server.
#[derive(Debug, Clone, PartialEq)]
pub struct RemotePlayback {
    pub session_id: String,
    device_id: String,
    pub device_name: String,
    pub item: BaseItemDto,
    pub position_ticks: i64,
    pub paused: bool,
    /// None when the device didn't say.
    pub audio_index: Option<i32>,
    /// Negative is off; none when the device didn't say.
    pub subtitle_index: Option<i32>,
    transcoding: bool,
    /// Whether the device hears of commands.
    connected: bool,
    /// The server's time of the last report: another one means that the device reported again.
    reported_at: String,
}

/// Servers write the same id with or without dashes.
fn same_id(a: &str, b: &str) -> bool {
    let plain = |id: &str| id.replace('-', "").to_ascii_lowercase();
    plain(a) == plain(b)
}

/// The videos that play in `user_id`'s sessions other than `own_session`. An admin is given every
/// user's sessions. The session tells this browser from another, not the device id, which all web
/// clients share; the tabs of one browser share its session, so what plays in another tab isn't
/// elsewhere.
fn playing_elsewhere(sessions: Vec<SessionInfo>, user_id: &str, own_session: &str) -> Vec<RemotePlayback> {
    sessions
        .into_iter()
        .filter(|s| !s.id.is_empty() && s.id != own_session && same_id(&s.user_id, user_id))
        .filter_map(|s| {
            let item = s
                .now_playing_item
                .filter(|i| matches!(i.item_type.as_str(), "Movie" | "Episode" | "Video"))?;
            let state = s.play_state;
            // This player plays an item's first version, and the indexes are of the one played.
            let same_version = state.media_source_id.as_deref().is_none_or(|id| same_id(id, &item.id));
            Some(RemotePlayback {
                session_id: s.id,
                device_id: s.device_id,
                device_name: s.device_name,
                position_ticks: state.position_ticks.unwrap_or(0).max(0),
                paused: state.is_paused,
                // Some clients say -1 for "not known".
                audio_index: state.audio_stream_index.filter(|i| *i >= 0 && same_version),
                subtitle_index: state.subtitle_stream_index.filter(|_| same_version),
                transcoding: state.play_method.as_deref() == Some("Transcode"),
                connected: s.supports_remote_control,
                reported_at: s.last_playback_check_in,
                item,
            })
        })
        .collect()
}

/// Whether to offer `now`, whose playback was taken over when it stood at `then`. Not while it
/// still stands there: its device is gone, or is a paused player that takes no commands. Going
/// back to it would be going back in the item.
fn offered_again(now: &RemotePlayback, then: &RemotePlayback) -> bool {
    let stands_still = now.paused
        && now.item.id == then.item.id
        && (now.position_ticks - then.position_ticks).abs() < SAME_PLACE_TICKS;
    now.reported_at != then.reported_at && !stands_still
}

/// What a takeover needs of the server, and the time.
trait Server {
    /// What `of`'s session plays now.
    async fn now_playing(&self, of: &RemotePlayback) -> Result<Option<RemotePlayback>, String>;
    /// Sends a session one of Jellyfin's `PlaystateCommand`s.
    async fn command(&self, session_id: &str, command: &str) -> Result<(), String>;
    async fn sleep(&self, ms: u32);
    fn now_ms(&self) -> f64;
}

/// Stops `offered` on its device, and answers what to play here, from the position it had there at
/// that moment: the device is asked to pause first, and reports where it is. One that has no
/// connection, or doesn't answer, is where it last reported. It may play something else by now
/// than when it was offered: then that. None when it stopped by itself meanwhile: the server has
/// its last position.
async fn take_over(server: &impl Server, offered: &RemotePlayback) -> Option<RemotePlayback> {
    let id = offered.session_id.as_str();
    let mut last = Some(offered.clone());
    let asked = offered.connected && server.command(id, "Pause").await.is_ok();
    let began = server.now_ms();
    let mut absent_since = None;
    loop {
        match server.now_playing(offered).await {
            Ok(Some(now)) => {
                // A pause has no effect between two streams.
                let ask_again = asked && absent_since.take().is_some();
                let answered = now.paused && now.reported_at != offered.reported_at;
                let connected = now.connected;
                last = Some(now);
                if !asked || !connected || answered {
                    break;
                }
                if ask_again {
                    let _ = server.command(id, "Pause").await;
                }
            }
            Ok(None) => {
                last = None;
                let since = *absent_since.get_or_insert_with(|| server.now_ms());
                if server.now_ms() - since >= BETWEEN_WAIT_MS {
                    break;
                }
            }
            Err(_) if !asked => break,
            Err(_) => {}
        }
        if server.now_ms() - began >= PAUSE_WAIT_MS {
            break;
        }
        server.sleep(POLL_MS).await;
    }
    // Also when it didn't answer: it may be late, or be away and hear of it when it is back.
    let stopping = server.command(id, "Stop").await.is_ok();
    // Playback here needn't wait for the stop: the server keeps the position with the latest
    // playback, whatever order the reports come in.
    if stopping && last.as_ref().is_some_and(|l| l.transcoding && l.connected) {
        let began = server.now_ms();
        while server.now_ms() - began < STOP_WAIT_MS
            && !matches!(server.now_playing(offered).await, Ok(None))
        {
            server.sleep(POLL_MS).await;
        }
    }
    last
}

struct HttpServer(SessionAuth);

impl Server for HttpServer {
    async fn now_playing(&self, of: &RemotePlayback) -> Result<Option<RemotePlayback>, String> {
        let playing = fetch_elsewhere(&self.0, Some(&of.device_id)).await?;
        Ok(playing.into_iter().find(|p| p.session_id == of.session_id))
    }

    async fn command(&self, session_id: &str, command: &str) -> Result<(), String> {
        // Every stop from here is for a takeover, and the device tells its user so.
        let query = if command == "Stop" { "?takenOver=true" } else { "" };
        let url = format!("/Sessions/{session_id}/Playing/{command}{query}");
        api::post_empty(&url, Some(&self.0.token), None).await
    }

    async fn sleep(&self, ms: u32) {
        let promise = js_sys::Promise::new(&mut |resolve, _| {
            let _ = gloo_utils::window()
                .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms as i32);
        });
        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
    }

    fn now_ms(&self) -> f64 {
        js_sys::Date::now()
    }
}

/// What the user's other sessions play, of one device or of all.
async fn fetch_elsewhere(auth: &SessionAuth, device_id: Option<&str>) -> Result<Vec<RemotePlayback>, String> {
    let (sessions, own) = api::fetch_sessions(auth, device_id).await?;
    Ok(playing_elsewhere(sessions, &auth.user.id, &own))
}

/// What the user's other sessions play, from a `Sessions` message; none if it is no such.
fn pushed_elsewhere(message: ServerMessage, user_id: &str) -> Option<Vec<RemotePlayback>> {
    if message.message_type != "Sessions" {
        return None;
    }
    let sessions = serde_json::from_value(message.data).ok()?;
    Some(playing_elsewhere(sessions, user_id, &message.own_session_id?))
}

/// Where the home page has the sessions from.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    /// The server should send them any moment.
    Waiting { asked: bool },
    /// It sends them after every change.
    Pushed,
    /// It doesn't, so the page asks every now and then, until it does.
    Polled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Next {
    Nothing,
    /// Ask once, and poll if nothing is sent in time.
    AskAndWait,
    /// Ask now and then.
    Poll,
    /// Stop waiting and asking.
    Rest,
}

impl Source {
    fn listed(&mut self) -> Next {
        match std::mem::replace(self, Source::Pushed) {
            Source::Pushed => Next::Nothing,
            _ => Next::Rest,
        }
    }

    fn closed(&mut self) -> Next {
        match self {
            Source::Pushed | Source::Waiting { asked: false } => {
                *self = Source::Waiting { asked: true };
                Next::AskAndWait
            }
            _ => Next::Nothing,
        }
    }

    fn waited(&mut self) -> Next {
        match self {
            Source::Waiting { .. } => {
                *self = Source::Polled;
                Next::Poll
            }
            _ => Next::Nothing,
        }
    }
}

/// Tells what plays elsewhere, now and whenever that changes, until it is dropped.
struct ElsewhereWatch {
    _socket: ServerSocket,
    watch: Rc<Watch>,
}

struct Watch {
    auth: SessionAuth,
    show: Callback<Vec<RemotePlayback>>,
    source: Cell<Source>,
    /// The wait for the server's message, or the polling.
    timer: RefCell<Option<Timer>>,
    /// Counts what was shown, and the end: an answer that is late for one of these isn't used.
    shown: Cell<u32>,
}

enum Timer {
    Wait { _timer: Timeout },
    Poll { _timer: Interval },
}

impl ElsewhereWatch {
    fn new(auth: SessionAuth, show: Callback<Vec<RemotePlayback>>) -> Self {
        let token = auth.token.clone();
        let watch = Rc::new(Watch {
            auth,
            show,
            source: Cell::new(Source::Waiting { asked: false }),
            timer: RefCell::default(),
            shown: Cell::new(0),
        });
        watch.wait();
        let on_event = {
            let watch = watch.clone();
            Callback::from(move |event| match event {
                SocketEvent::Message(message) => {
                    if let Some(playing) = pushed_elsewhere(message, &watch.auth.user.id) {
                        watch.step(Source::listed);
                        watch.shown.set(watch.shown.get() + 1);
                        watch.show.emit(playing);
                    }
                }
                SocketEvent::Closed => watch.step(Source::closed),
            })
        };
        Self { _socket: ServerSocket::new(&token, Some(WATCH_SESSIONS), on_event), watch }
    }
}

impl Drop for ElsewhereWatch {
    fn drop(&mut self) {
        self.watch.timer.take();
        self.watch.shown.set(self.watch.shown.get() + 1);
    }
}

impl Watch {
    fn step(self: &Rc<Self>, change: fn(&mut Source) -> Next) {
        let mut source = self.source.get();
        let next = change(&mut source);
        self.source.set(source);
        match next {
            Next::Nothing => {}
            Next::Rest => drop(self.timer.take()),
            Next::AskAndWait => {
                self.ask();
                self.wait();
            }
            Next::Poll => {
                self.ask();
                let watch = self.clone();
                let timer = Interval::new(ASK_MS, move || watch.ask());
                self.timer.replace(Some(Timer::Poll { _timer: timer }));
            }
        }
    }

    fn wait(self: &Rc<Self>) {
        let watch = self.clone();
        let timer = Timeout::new(PUSH_WAIT_MS, move || watch.step(Source::waited));
        self.timer.replace(Some(Timer::Wait { _timer: timer }));
    }

    fn ask(self: &Rc<Self>) {
        let watch = self.clone();
        let shown = watch.shown.get();
        spawn_local(async move {
            // Without an answer nothing can be taken over either.
            let playing = fetch_elsewhere(&watch.auth, None).await.unwrap_or_default();
            if watch.shown.get() == shown {
                watch.show.emit(playing);
            }
        });
    }
}

/// A playback on its way from the home page to the player.
#[derive(Debug, Clone, PartialEq)]
pub struct Handoff {
    pub item_id: String,
    pub start_secs: f64,
    /// The item, if it is loaded already.
    pub item: Option<BaseItemDto>,
}

thread_local! {
    /// What was taken over last from each session, as it stood then.
    static TAKEN: RefCell<HashMap<String, RemotePlayback>> = RefCell::default();
    /// Not in the address, or a reload would go back to where the playback was taken over.
    static HANDOFF: RefCell<Option<Handoff>> = const { RefCell::new(None) };
}

/// What was handed to the player of `item_id`, once.
pub fn receive_handoff(item_id: &str) -> Option<Handoff> {
    HANDOFF.with(|h| h.borrow_mut().take()).filter(|h| h.item_id == item_id)
}

fn where_label(playback: &RemotePlayback) -> String {
    let device = match playback.device_name.trim() {
        "" => "another device",
        name => name,
    };
    format!("{} on {device}", if playback.paused { "Paused" } else { "Playing" })
}

/// How much of the item is played, in percent.
fn played_pct(playback: &RemotePlayback) -> f64 {
    match playback.item.run_time_ticks {
        Some(total) if total > 0 => {
            (playback.position_ticks as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
        }
        _ => 0.0,
    }
}

#[derive(Properties, PartialEq)]
pub struct ElsewhereProps {
    pub auth: SessionAuth,
    pub on_play: Callback<(String, Option<i32>, Option<i32>, bool)>,
}

/// Offers what the user's other devices play, to be continued here.
#[function_component(ElsewhereOffers)]
pub fn elsewhere_offers(props: &ElsewhereProps) -> Html {
    let offers = use_state_eq(Vec::<RemotePlayback>::new);
    // The session that is being taken over. In a ref too: a second click may come before the
    // render that disables the button.
    let taking = use_state(|| Option::<String>::None);
    let taking_now = use_mut_ref(|| false);
    // Set when the home page is left for another.
    let left = (*use_memo((), |_| Rc::new(Cell::new(false)))).clone();
    {
        let left = left.clone();
        use_effect_with((), move |_| move || left.set(true));
    }

    let visible = use_state_eq(|| !gloo_utils::document().hidden());
    {
        let visible = visible.clone();
        use_effect_with((), move |_| {
            let document = gloo_utils::document();
            let listener = EventListener::new(&document, "visibilitychange", move |_| {
                visible.set(!gloo_utils::document().hidden());
            });
            move || drop(listener)
        });
    }
    {
        let auth = props.auth.clone();
        let offers = offers.clone();
        let taking_now = taking_now.clone();
        use_effect_with((auth.token.clone(), *visible), move |(_, visible)| {
            let show = Callback::from(move |mut playing: Vec<RemotePlayback>| {
                // The one that is being taken over stays until the player opens.
                if *taking_now.borrow() {
                    return;
                }
                TAKEN.with(|taken| {
                    let taken = taken.borrow();
                    playing.retain(|p| {
                        taken.get(&p.session_id).is_none_or(|then| offered_again(p, then))
                    });
                });
                offers.set(playing);
            });
            let watch = visible.then(|| ElsewhereWatch::new(auth, show));
            move || drop(watch)
        });
    }

    if offers.is_empty() {
        return html! {};
    }
    let image_token = props.auth.image_token.as_deref();
    html! {
        <section class="jf-elsewhere" aria-label="Playing on your other devices">
            {
                for offers.iter().map(|playback| {
                    let on_continue = {
                        let auth = props.auth.clone();
                        let on_play = props.on_play.clone();
                        let playback = playback.clone();
                        let (taking, taking_now) = (taking.clone(), taking_now.clone());
                        let left = left.clone();
                        Callback::from(move |_: MouseEvent| {
                            if taking_now.replace(true) {
                                return;
                            }
                            taking.set(Some(playback.session_id.clone()));
                            continue_here(auth.clone(), playback.clone(), left.clone(), on_play.clone());
                        })
                    };
                    let item = &playback.item;
                    let title = item.series_name.as_ref().unwrap_or(&item.name);
                    let episode = item.series_name.is_some().then(|| match item.episode_code() {
                        Some(code) => format!("{code} - {}", item.name),
                        None => item.name.clone(),
                    });
                    let img = api::item_image_url_sized(item, "Primary", image_token, Some(480), None);
                    let busy = taking.as_ref() == Some(&playback.session_id);
                    html! {
                        <div class="jf-elsewhere-card" key={playback.session_id.clone()}>
                            <div class="jf-thumb-box">
                                <img src={img} alt="" />
                                <div class="jf-progress-track">
                                    <div class="jf-progress-fill" style={format!("width:{:.1}%", played_pct(playback))} />
                                </div>
                            </div>
                            <div class="jf-elsewhere-text">
                                <div class="jf-elsewhere-where">{where_label(playback)}</div>
                                <div class="jf-elsewhere-title">{title}</div>
                                if let Some(episode) = episode {
                                    <div class="jf-elsewhere-where">{episode}</div>
                                }
                                <button
                                    type="button"
                                    class="jf-btn-primary jf-elsewhere-btn"
                                    disabled={taking.is_some()}
                                    aria-busy={busy.to_string()}
                                    onclick={on_continue}
                                >
                                    {"Continue here"}
                                </button>
                            </div>
                        </div>
                    }
                })
            }
        </section>
    }
}

/// What the player is opened with after a takeover: nothing if the user `left` the home page for
/// another meanwhile, or another video. The playback stopped on its device then, and the server has
/// its position.
fn opened_with(left: bool, offered: &RemotePlayback, taken: Option<&RemotePlayback>) -> Option<(String, Option<i32>, Option<i32>, bool)> {
    if left {
        return None;
    }
    Some(match taken {
        Some(p) => (p.item.id.clone(), p.audio_index, p.subtitle_index, false),
        None => (offered.item.id.clone(), None, None, false),
    })
}

/// Takes `offered` over and opens the player, unless the user `left` the home page by then. The
/// item and its stream token load meanwhile, so that the player only waits for the stream.
fn continue_here(
    auth: SessionAuth,
    offered: RemotePlayback,
    left: Rc<Cell<bool>>,
    on_play: Callback<(String, Option<i32>, Option<i32>, bool)>,
) {
    let loaded = Rc::new(RefCell::new(None::<BaseItemDto>));
    {
        let (auth, loaded, id) = (auth.clone(), loaded.clone(), offered.item.id.clone());
        spawn_local(async move {
            if let Ok(item) = api::fetch_item(&auth, &id).await {
                *loaded.borrow_mut() = Some(item);
            }
        });
    }
    if let Some(ticks) = offered.item.run_time_ticks.filter(|t| *t > 0) {
        let (auth, id) = (auth.clone(), offered.item.id.clone());
        let need = api::TokenNeed::Covering { remaining_secs: ticks as f64 / TICKS_PER_SEC };
        spawn_local(async move {
            // Kept for the player, which asks for it itself if this fails.
            let _ = api::item_stream_token(&auth, &id, need).await;
        });
    }
    spawn_local(async move {
        let server = HttpServer(auth);
        let taken = take_over(&server, &offered).await;
        let Some(open) = opened_with(left.get(), &offered, taken.as_ref()) else {
            return;
        };
        if let Some(playback) = taken {
            let handoff = Handoff {
                start_secs: playback.position_ticks as f64 / TICKS_PER_SEC,
                item: loaded.borrow_mut().take().filter(|i| i.id == open.0),
                item_id: open.0.clone(),
            };
            HANDOFF.with(|h| *h.borrow_mut() = Some(handoff));
            TAKEN.with(|t| t.borrow_mut().insert(playback.session_id.clone(), playback));
        }
        on_play.emit(open);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    const SECOND: i64 = 10_000_000;

    /// Runs a future that never waits for anything outside.
    fn run<T>(future: impl Future<Output = T>) -> T {
        let mut future = pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..10_000 {
            if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
        }
        panic!("the future waits");
    }

    fn sessions(json: serde_json::Value) -> Vec<SessionInfo> {
        serde_json::from_value(json).unwrap()
    }

    fn phone() -> serde_json::Value {
        serde_json::json!({
            "Id": "s-phone", "UserId": "AB-CD", "DeviceId": "phone", "DeviceName": "Phone",
            "SupportsRemoteControl": true, "LastPlaybackCheckIn": "t1",
            "PlayState": {
                "PositionTicks": 100 * SECOND, "IsPaused": false, "AudioStreamIndex": 2,
                "SubtitleStreamIndex": -1, "MediaSourceId": "film", "PlayMethod": "DirectPlay",
            },
            "NowPlayingItem": { "Id": "film", "Name": "Film", "Type": "Movie", "RunTimeTicks": 400 * SECOND },
        })
    }

    fn playback() -> RemotePlayback {
        playing_elsewhere(sessions(serde_json::json!([phone()])), "abcd", "s-own").remove(0)
    }

    #[test]
    fn the_users_other_sessions_that_play_a_video_are_offered() {
        let mut others = vec![phone()];
        for (key, value) in [
            ("Id", serde_json::json!("s-own")), // this browser, or another tab of it
            ("UserId", serde_json::json!("someone")),
            ("NowPlayingItem", serde_json::Value::Null),
            ("NowPlayingItem", serde_json::json!({ "Id": "song", "Name": "Song", "Type": "Audio" })),
        ] {
            let mut session = phone();
            session[key] = value;
            others.push(session);
        }
        let offered = playing_elsewhere(sessions(serde_json::json!(others)), "abcd", "s-own");
        assert_eq!(offered.len(), 1);
        let p = &offered[0];
        assert_eq!((p.session_id.as_str(), p.position_ticks), ("s-phone", 100 * SECOND));
        assert_eq!((p.audio_index, p.subtitle_index), (Some(2), Some(-1)));
        assert!(p.connected && !p.paused && !p.transcoding);
        assert_eq!(where_label(p), "Playing on Phone");
        assert_eq!(played_pct(p), 25.0);
    }

    #[test]
    fn another_browser_with_the_same_device_id_is_elsewhere() {
        let mut other = phone();
        other["Id"] = serde_json::json!("s-other");
        other["DeviceId"] = serde_json::json!("jf-web-wasm");
        let own = serde_json::json!({ "Id": "s-own", "UserId": "abcd", "DeviceId": "jf-web-wasm" });
        assert_eq!(playing_elsewhere(sessions(serde_json::json!([own, other])), "abcd", "s-own").len(), 1);
    }

    #[test]
    fn a_message_with_the_sessions_tells_what_plays_elsewhere() {
        let mut own = phone();
        own["Id"] = serde_json::json!("s-own");
        let message = |message_type: &str, own_id: serde_json::Value| {
            serde_json::from_value(serde_json::json!({
                "MessageType": message_type, "OwnSessionId": own_id, "Data": [own, phone()],
            }))
            .unwrap()
        };
        let playing = pushed_elsewhere(message("Sessions", "s-own".into()), "abcd").unwrap();
        assert_eq!(playing, [playback()]);
        assert!(pushed_elsewhere(message("Playstate", "s-own".into()), "abcd").is_none());
        // It can't tell its own playback then.
        assert!(pushed_elsewhere(message("Sessions", serde_json::Value::Null), "abcd").is_none());
    }

    #[test]
    fn the_page_asks_only_while_the_server_sends_nothing() {
        let mut source = Source::Waiting { asked: false };
        assert_eq!(source.listed(), Next::Rest);
        assert_eq!(source.listed(), Next::Nothing);
        // The connection breaks: once at once, and regularly if it doesn't come back in time.
        assert_eq!(source.closed(), Next::AskAndWait);
        assert_eq!(source.closed(), Next::Nothing, "the next try failed too");
        assert_eq!(source.waited(), Next::Poll);
        assert_eq!(source.closed(), Next::Nothing);
        assert_eq!(source.listed(), Next::Rest, "it is back");
        assert_eq!(source.waited(), Next::Nothing);
        // One that can't be made at all.
        let mut source = Source::Waiting { asked: false };
        assert_eq!(source.closed(), Next::AskAndWait);
        // One on which nothing comes.
        let mut source = Source::Waiting { asked: false };
        assert_eq!(source.waited(), Next::Poll);
    }

    #[test]
    fn tracks_that_were_not_said_or_are_of_another_version_are_not_taken() {
        let mut s = phone();
        s["PlayState"]["AudioStreamIndex"] = serde_json::json!(-1);
        s["PlayState"]["SubtitleStreamIndex"] = serde_json::Value::Null;
        s["PlayState"]["IsPaused"] = serde_json::json!(true);
        s["DeviceName"] = serde_json::json!("");
        let p = playing_elsewhere(sessions(serde_json::json!([s])), "abcd", "s-own").remove(0);
        assert_eq!((p.audio_index, p.subtitle_index), (None, None));
        assert_eq!(where_label(&p), "Paused on another device");
        let mut s = phone();
        s["PlayState"]["MediaSourceId"] = serde_json::json!("directors-cut");
        let p = playing_elsewhere(sessions(serde_json::json!([s])), "abcd", "s-own").remove(0);
        assert_eq!((p.audio_index, p.subtitle_index), (None, None));
    }

    #[test]
    fn what_was_taken_over_is_offered_again_once_it_goes_on() {
        let then = playback();
        let at = |seconds, paused, reported_at: &str| RemotePlayback {
            position_ticks: seconds * SECOND,
            paused,
            reported_at: reported_at.into(),
            ..playback()
        };
        assert!(!offered_again(&at(100, false, "t1"), &then), "gone");
        assert!(!offered_again(&at(100, true, "t2"), &then), "goes on reporting its pause");
        assert!(offered_again(&at(110, false, "t2"), &then));
        assert!(offered_again(&at(300, true, "t2"), &then));
    }

    /// A device that answers a pause `answers_after` ms later, on a server with a clock.
    struct Fake {
        clock: Cell<f64>,
        state: RefCell<Option<RemotePlayback>>,
        answers_after: Option<f64>,
        /// When it goes on after playing nothing.
        returns_at: Option<f64>,
        paused_at: Cell<Option<f64>>,
        stops_after: f64,
        stopped_at: Cell<Option<f64>>,
        commands: RefCell<Vec<String>>,
        fails: bool,
    }

    impl Fake {
        fn new(state: Option<RemotePlayback>, answers_after: Option<f64>) -> Self {
            Self {
                clock: Cell::new(0.0),
                state: RefCell::new(state),
                answers_after,
                returns_at: None,
                paused_at: Cell::new(None),
                stops_after: 50.0,
                stopped_at: Cell::new(None),
                commands: RefCell::default(),
                fails: false,
            }
        }

        fn commands(&self) -> String {
            self.commands.borrow().join(" ")
        }
    }

    impl Server for Fake {
        async fn now_playing(&self, _of: &RemotePlayback) -> Result<Option<RemotePlayback>, String> {
            self.clock.set(self.clock.get() + 10.0);
            if self.fails {
                return Err("HTTP 502".into());
            }
            let now = self.clock.get();
            if self.stopped_at.get().is_some_and(|at| now >= at + self.stops_after)
                || self.returns_at.is_some_and(|at| now < at)
            {
                return Ok(None);
            }
            let mut state = self.state.borrow().clone();
            if let (Some(s), Some(at), Some(after)) = (&mut state, self.paused_at.get(), self.answers_after)
                && now >= at + after
            {
                (s.paused, s.position_ticks, s.reported_at) = (true, 107 * SECOND, "t2".into());
            }
            Ok(state)
        }

        async fn command(&self, _session: &str, command: &str) -> Result<(), String> {
            self.clock.set(self.clock.get() + 10.0);
            self.commands.borrow_mut().push(command.to_string());
            let now = self.clock.get();
            match command {
                // Lost while it plays nothing.
                "Pause" if self.returns_at.is_none_or(|at| now >= at) => self.paused_at.set(Some(now)),
                "Stop" => self.stopped_at.set(Some(now)),
                _ => {}
            }
            Ok(())
        }

        async fn sleep(&self, ms: u32) {
            self.clock.set(self.clock.get() + f64::from(ms));
        }

        fn now_ms(&self) -> f64 {
            self.clock.get()
        }
    }

    #[test]
    fn a_connected_device_says_where_it_is_before_it_stops() {
        let server = Fake::new(Some(playback()), Some(60.0));
        let taken = run(take_over(&server, &playback())).unwrap();
        assert_eq!(taken.position_ticks, 107 * SECOND);
        assert_eq!(server.commands(), "Pause Stop");
        assert!(server.clock.get() < 250.0, "took {} ms", server.clock.get());
    }

    #[test]
    fn a_device_without_a_connection_is_not_waited_for() {
        let offered = RemotePlayback { connected: false, ..playback() };
        let now = RemotePlayback { position_ticks: 104 * SECOND, ..offered.clone() };
        let server = Fake::new(Some(now), None);
        let taken = run(take_over(&server, &offered)).unwrap();
        assert_eq!(taken.position_ticks, 104 * SECOND, "its last report");
        assert_eq!(server.commands(), "Stop");
        assert!(server.clock.get() < 50.0);
    }

    #[test]
    fn a_device_that_does_not_answer_is_where_it_last_was_and_stops_later() {
        let server = Fake::new(Some(playback()), None);
        let taken = run(take_over(&server, &playback())).unwrap();
        assert_eq!(taken.position_ticks, 100 * SECOND);
        assert_eq!(server.commands(), "Pause Stop");
        assert!((1_400.0..1_800.0).contains(&server.clock.get()), "took {} ms", server.clock.get());
    }

    #[test]
    fn a_device_that_stopped_by_itself_leaves_the_position_to_the_server() {
        let server = Fake::new(None, None);
        assert_eq!(run(take_over(&server, &playback())), None);
        assert_eq!(server.commands(), "Pause Stop", "it may only have been about to go on");
        assert!(server.clock.get() < 1_300.0);
    }

    #[test]
    fn a_device_between_two_episodes_is_asked_again() {
        let next = RemotePlayback {
            item: BaseItemDto { id: "next".into(), ..playback().item },
            ..playback()
        };
        let server = Fake { returns_at: Some(400.0), ..Fake::new(Some(next), Some(60.0)) };
        let taken = run(take_over(&server, &playback())).unwrap();
        assert_eq!(taken.item.id, "next");
        assert!(taken.paused);
        assert_eq!(server.commands(), "Pause Pause Stop");
    }

    #[test]
    fn a_transcode_has_a_moment_to_end() {
        let offered = RemotePlayback { transcoding: true, ..playback() };
        let server = Fake { stops_after: 300.0, ..Fake::new(Some(offered.clone()), Some(60.0)) };
        run(take_over(&server, &offered)).unwrap();
        let waited = server.clock.get() - server.stopped_at.get().unwrap();
        assert!((300.0..450.0).contains(&waited), "waited {waited} ms");
        let server = Fake { stops_after: 1e9, ..Fake::new(Some(offered.clone()), Some(60.0)) };
        run(take_over(&server, &offered)).unwrap();
        assert!(server.clock.get() < 1_500.0, "but not forever");
    }

    #[test]
    fn without_an_answer_from_the_server_the_offer_counts() {
        let server = Fake { fails: true, ..Fake::new(None, None) };
        assert_eq!(run(take_over(&server, &playback())).unwrap(), playback());
        assert!(server.clock.get() < 1_800.0);
    }

    #[test]
    fn the_player_opens_unless_the_user_went_elsewhere() {
        let taken = playback();
        let film = |audio, subtitle| Some(("film".to_string(), audio, subtitle, false));
        assert_eq!(opened_with(false, &playback(), Some(&taken)), film(Some(2), Some(-1)));
        assert_eq!(opened_with(false, &playback(), None), film(None, None));
        assert_eq!(opened_with(true, &playback(), Some(&taken)), None);
        assert_eq!(opened_with(true, &playback(), None), None);
    }

    #[test]
    fn a_handoff_is_for_one_player_once() {
        let handoff = Handoff { item_id: "film".into(), start_secs: 107.0, item: None };
        HANDOFF.with(|h| *h.borrow_mut() = Some(handoff.clone()));
        assert_eq!(receive_handoff("film"), Some(handoff.clone()));
        assert_eq!(receive_handoff("film"), None);
        HANDOFF.with(|h| *h.borrow_mut() = Some(handoff));
        assert_eq!(receive_handoff("other"), None);
        assert_eq!(receive_handoff("film"), None, "another player was opened meanwhile");
    }
}
