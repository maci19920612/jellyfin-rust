//! The player's reports to the server: what plays, where, and with which tracks. They are what
//! `GET /Sessions` shows other devices, and what the user's position is saved from.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use gloo_events::EventListener;
use gloo_storage::{LocalStorage, Storage};
use serde_json::{json, Value};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use yew::Callback;

use crate::api;

pub const TICKS_PER_SEC: f64 = 10_000_000.0;

/// A report that got no answer for this long doesn't hold up the next one.
const ANSWER_WAIT_MS: i32 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    Start,
    Progress,
    Stopped,
}

impl ReportKind {
    fn path(self) -> &'static str {
        match self {
            ReportKind::Start => "/Sessions/Playing",
            ReportKind::Progress => "/Sessions/Playing/Progress",
            ReportKind::Stopped => "/Sessions/Playing/Stopped",
        }
    }
}

/// What a player plays.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playing {
    pub item_id: String,
    pub seconds: f64,
    pub paused: bool,
    pub audio_index: Option<i32>,
    /// None is off.
    pub subtitle_index: Option<i32>,
    pub transcoding: bool,
    /// The HLS session that the server can end when playback stops.
    pub hls_session: Option<String>,
}

fn report_body(kind: ReportKind, playing: &Playing) -> Value {
    let mut body = json!({
        "ItemId": playing.item_id,
        "MediaSourceId": playing.item_id,
        "PositionTicks": (playing.seconds.max(0.0) * TICKS_PER_SEC) as i64,
        "IsPaused": playing.paused,
        "SubtitleStreamIndex": playing.subtitle_index.unwrap_or(-1),
        "PlayMethod": if playing.transcoding { "Transcode" } else { "DirectPlay" },
    });
    if let Some(audio) = playing.audio_index {
        body["AudioStreamIndex"] = json!(audio);
    }
    // The server ends the play session that any report names.
    if kind == ReportKind::Stopped
        && let Some(id) = &playing.hls_session
    {
        body["PlaySessionId"] = json!(id);
    }
    body
}

const LAST_TAB_STORAGE_KEY: &str = "jf_rust_last_reporting_tab_v1";

/// Whether the server's session shows what this tab plays. The tabs of one browser share the
/// session, which shows the playback that reported last. Without a note of it, it is this one.
fn is_last_tab(last: Option<&str>, this: &str) -> bool {
    last.is_none_or(|last| last == this)
}

/// [`is_last_tab`], by the note that every report leaves in the browser's storage.
pub fn reported_last() -> bool {
    let last: Option<String> = LocalStorage::get(LAST_TAB_STORAGE_KEY).ok();
    THIS_TAB.with(|this| is_last_tab(last.as_deref(), this))
}

struct Report {
    kind: ReportKind,
    item_id: String,
    token: String,
    body: Value,
    sent: Option<Callback<()>>,
}

/// Adds a report to those that wait for the one on its way. Of several progress reports in a row
/// only the last says anything.
fn enqueue(queue: &mut VecDeque<Report>, report: Report) {
    if report.kind == ReportKind::Progress
        && queue.back().is_some_and(|b| b.kind == ReportKind::Progress && b.item_id == report.item_id)
    {
        queue.pop_back();
    }
    queue.push_back(report);
}

/// What still has to be sent of the reports that wait while the page is being left: the ends of
/// playbacks, in order. The rest says nothing once the page is gone. Empties the queue, and answers
/// those that are dropped too, whose senders wait to hear of them.
fn take_stops(queue: &mut VecDeque<Report>) -> (Vec<Report>, Vec<Report>) {
    queue.drain(..).partition(|r| r.kind == ReportKind::Stopped)
}

/// Sends the reports of ended playbacks that still wait, at once: nothing runs after `pagehide`.
fn flush_stops() {
    let (stops, dropped) = QUEUE.with(|q| take_stops(&mut q.borrow_mut()));
    for stop in &stops {
        send_leaving(&stop.token, &stop.body);
    }
    for sent in stops.into_iter().chain(dropped).filter_map(|r| r.sent) {
        sent.emit(());
    }
}

thread_local! {
    /// For the whole page: the player whose end waits may be closed already.
    static ON_LEAVE: EventListener =
        EventListener::new(&gloo_utils::window(), "pagehide", |_| flush_stops());
    static THIS_TAB: String = format!("{}-{}", js_sys::Date::now(), js_sys::Math::random());
    static QUEUE: RefCell<VecDeque<Report>> = const { RefCell::new(VecDeque::new()) };
    static SENDING: Cell<bool> = const { Cell::new(false) };
}

/// Sends a report after those before it, so that they arrive in order. `sent` hears when it was
/// answered, or failed.
pub fn report(token: &str, kind: ReportKind, playing: &Playing, sent: Option<Callback<()>>) {
    if kind != ReportKind::Stopped {
        let _ = THIS_TAB.with(|this| LocalStorage::set(LAST_TAB_STORAGE_KEY, this));
    }
    let report = Report {
        kind,
        item_id: playing.item_id.clone(),
        token: token.to_string(),
        body: report_body(kind, playing),
        sent,
    };
    ON_LEAVE.with(|_| ());
    QUEUE.with(|q| enqueue(&mut q.borrow_mut(), report));
    if SENDING.replace(true) {
        return;
    }
    spawn_local(async {
        while let Some(report) = QUEUE.with(|q| q.borrow_mut().pop_front()) {
            if let Some(answer) = send(&report.token, report.kind, &report.body) {
                let answer = JsFuture::from(first_of(answer)).await;
                if let Some(resp) = answer.ok().and_then(|r| r.dyn_into::<web_sys::Response>().ok()) {
                    api::handle_http_status(resp.status(), true);
                }
            }
            if let Some(sent) = report.sent {
                sent.emit(());
            }
        }
        SENDING.set(false);
    });
}

/// Reports the end of a playback while the page is being left, when nothing can wait: it goes out
/// at once, after the ends that waited.
pub fn report_stopped_leaving(token: &str, playing: &Playing) {
    flush_stops();
    send_leaving(token, &report_body(ReportKind::Stopped, playing));
}

fn send_leaving(token: &str, body: &Value) {
    if let Some(answer) = send(token, ReportKind::Stopped, body) {
        // Nobody waits for the answer; a failure is no unhandled rejection though.
        spawn_local(async move {
            let _ = JsFuture::from(answer).await;
        });
    }
}

/// Posts a report with `keepalive`, which lets the browser finish it after the page is gone.
/// (`sendBeacon` does too, but can't carry the token in a header.)
fn send(token: &str, kind: ReportKind, body: &Value) -> Option<js_sys::Promise> {
    let headers = web_sys::Headers::new().ok()?;
    headers.set("Content-Type", "application/json").ok()?;
    headers.set("X-Emby-Authorization", &api::auth_header(Some(token))).ok()?;
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_headers(&headers);
    init.set_body(&JsValue::from_str(&body.to_string()));
    let _ = js_sys::Reflect::set(&init, &"keepalive".into(), &JsValue::TRUE);
    Some(gloo_utils::window().fetch_with_str_and_init(kind.path(), &init))
}

/// `answer`, or undefined after [`ANSWER_WAIT_MS`].
fn first_of(answer: js_sys::Promise) -> js_sys::Promise {
    let timeout = js_sys::Promise::new(&mut |resolve, _| {
        let _ = gloo_utils::window()
            .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ANSWER_WAIT_MS);
    });
    js_sys::Promise::race(&js_sys::Array::of2(&answer, &timeout))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing() -> Playing {
        Playing {
            item_id: "film".into(),
            seconds: 61.5,
            paused: true,
            audio_index: Some(2),
            subtitle_index: None,
            transcoding: true,
            hls_session: Some("hls-1".into()),
        }
    }

    #[test]
    fn a_report_names_the_position_and_the_tracks() {
        let body = report_body(ReportKind::Progress, &playing());
        assert_eq!(body["ItemId"], "film");
        assert_eq!(body["PositionTicks"], 615_000_000);
        assert_eq!(body["IsPaused"], true);
        assert_eq!(body["AudioStreamIndex"], 2);
        assert_eq!(body["SubtitleStreamIndex"], -1, "off is said");
        assert_eq!(body["PlayMethod"], "Transcode");
    }

    #[test]
    fn only_a_stop_ends_the_hls_session() {
        assert!(report_body(ReportKind::Start, &playing())["PlaySessionId"].is_null());
        assert!(report_body(ReportKind::Progress, &playing())["PlaySessionId"].is_null());
        assert_eq!(report_body(ReportKind::Stopped, &playing())["PlaySessionId"], "hls-1");
    }

    #[test]
    fn the_ends_that_wait_are_sent_when_the_page_is_left() {
        let add = |kind, n: i32| Report {
            kind,
            item_id: String::new(),
            token: String::new(),
            body: json!(n),
            sent: None,
        };
        let mut queue = VecDeque::from([
            add(ReportKind::Progress, 1),
            add(ReportKind::Stopped, 2),
            add(ReportKind::Start, 3),
            add(ReportKind::Stopped, 4),
        ]);
        let (stops, dropped) = take_stops(&mut queue);
        let bodies = |reports: &[Report]| -> Vec<i64> {
            reports.iter().map(|r| r.body.as_i64().unwrap()).collect()
        };
        assert_eq!(bodies(&stops), [2, 4]);
        assert_eq!(bodies(&dropped), [1, 3]);
        assert!(queue.is_empty());
    }

    #[test]
    fn the_session_shows_the_tab_that_reported_last() {
        assert!(is_last_tab(Some("a"), "a"));
        assert!(!is_last_tab(Some("b"), "a"));
        assert!(is_last_tab(None, "a"), "no storage: a single tab still answers");
    }

    #[test]
    fn waiting_progress_reports_give_way_to_a_later_one() {
        let mut queue = VecDeque::new();
        let mut add = |kind, item: &str, n: i32| {
            enqueue(
                &mut queue,
                Report { kind, item_id: item.into(), token: String::new(), body: json!(n), sent: None },
            );
        };
        add(ReportKind::Start, "a", 1);
        add(ReportKind::Progress, "a", 2);
        add(ReportKind::Progress, "a", 3);
        add(ReportKind::Stopped, "a", 4);
        add(ReportKind::Start, "b", 5);
        add(ReportKind::Progress, "b", 6);
        let left: Vec<i64> = queue.iter().map(|r| r.body.as_i64().unwrap()).collect();
        assert_eq!(left, [1, 3, 4, 5, 6]);
    }
}
