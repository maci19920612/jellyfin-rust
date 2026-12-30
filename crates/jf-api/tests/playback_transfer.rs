//! One user's playback moving from one device to another: what `/Sessions` shows of it, the
//! playback commands, and which device's reports set the user's position.

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use futures::{SinkExt, StreamExt};
use http::{header, Method, Request, StatusCode};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use common::{mk_item_row, TestHarness};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const FILM: &str = "0000000000000000000000000000f11a";
const SECOND: i64 = 10_000_000;

/// One device of a user: its session's token and id.
struct Device {
    token: String,
    session: String,
}

struct Fixture {
    h: TestHarness,
    addr: SocketAddr,
    admin: Device,
    /// Two devices of the user bob, who is no admin.
    phone: Device,
    tablet: Device,
    bob: String,
}

async fn sign_in(h: &TestHarness, name: &str, password: &str, device: &str) -> (Device, String) {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/Users/AuthenticateByName")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            "Authorization",
            format!(r#"MediaBrowser Client="Test", Device="{device}", DeviceId="{device}", Version="1""#),
        )
        .body(Body::from(json!({ "Username": name, "Pw": password }).to_string()))
        .unwrap();
    let (st, _, bytes) = h.send(req).await;
    assert_eq!(st, StatusCode::OK);
    let auth: Value = serde_json::from_slice(&bytes).unwrap();
    let text = |v: &Value| v.as_str().unwrap().to_string();
    let device =
        Device { token: text(&auth["AccessToken"]), session: text(&auth["SessionInfo"]["Id"]) };
    (device, text(&auth["User"]["Id"]))
}

async fn fixture(name: &str) -> Fixture {
    let h = TestHarness::new(name).await;
    let (admin_token, _) = h.complete_setup_and_login().await;
    let (st, _) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&admin_token),
            Some(json!({ "Name": "bob", "Password": "bob-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let lib = h.state.db.create_library("Movies", "movies", &["/media".to_string()]).await.unwrap();
    let mut film = mk_item_row(FILM, &lib.id, "Movie", "Film");
    film.runtime_ticks = Some(1000 * SECOND);
    h.state.db.upsert_item(&film).await.unwrap();

    let (admin, _) = sign_in(&h, "admin", "secret", "admin-pc").await;
    let (phone, bob) = sign_in(&h, "bob", "bob-pw", "phone").await;
    let (tablet, _) = sign_in(&h, "bob", "bob-pw", "tablet").await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = h.app.clone();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    Fixture { h, addr, admin, phone, tablet, bob }
}

impl Fixture {
    /// Sends a playback report: `kind` is "", "/Progress" or "/Stopped".
    async fn report(&self, device: &Device, kind: &str, seconds: i64, paused: bool) {
        let body = json!({
            "ItemId": FILM, "PositionTicks": seconds * SECOND, "IsPaused": paused,
            "AudioStreamIndex": 2, "SubtitleStreamIndex": -1, "MediaSourceId": FILM, "PlayMethod": "DirectPlay",
        });
        let uri = format!("/Sessions/Playing{kind}");
        let (st, _) = self.h.json_req(Method::POST, &uri, Some(&device.token), Some(body)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
    }

    async fn command(&self, from: &Device, to: &Device, command: &str) -> StatusCode {
        let uri = format!("/Sessions/{}/Playing/{command}", to.session);
        self.h.json_req(Method::POST, &uri, Some(&from.token), None).await.0
    }

    async fn sessions(&self, device: &Device, query: &str) -> Vec<Value> {
        let uri = format!("/Sessions{query}");
        let (st, list) = self.h.json_req(Method::GET, &uri, Some(&device.token), None).await;
        assert_eq!(st, StatusCode::OK);
        list.as_array().unwrap().clone()
    }

    async fn session(&self, viewer: &Device, of: &Device) -> Value {
        let all = self.sessions(viewer, "").await;
        all.into_iter().find(|s| s["Id"] == of.session.as_str()).expect("session is listed")
    }

    /// The user's saved position of the film, in seconds.
    async fn position(&self) -> i64 {
        let data = self.h.state.db.get_user_item_data(&self.bob, FILM).await.unwrap();
        data.playback_position_ticks / SECOND
    }

    /// Moves a session's last playback report into the past.
    async fn age_report(&self, device: &Device, minutes: i64) {
        let at = (chrono::Utc::now() - chrono::Duration::minutes(minutes)).to_rfc3339();
        sqlx::query("UPDATE sessions SET last_playback_check_in = ? WHERE id = ?")
            .bind(at)
            .bind(&device.session)
            .execute(self.h.state.db.pool())
            .await
            .unwrap();
    }

    /// Connects a device's socket and consumes the greeting.
    async fn connect(&self, device: &Device) -> Socket {
        let url = format!("ws://{}/socket?api_key={}", self.addr, device.token);
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        assert_eq!(next(&mut ws).await.expect("greeting")["MessageType"], "ForceKeepAlive");
        ws
    }
}

async fn next(ws: &mut Socket) -> Option<Value> {
    loop {
        match tokio::time::timeout(Duration::from_millis(1500), ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => return serde_json::from_str(t.as_str()).ok(),
            Ok(Some(Ok(_))) => continue,
            _ => return None,
        }
    }
}

#[tokio::test]
async fn sessions_show_what_plays() {
    let f = fixture("transfer_now_playing").await;
    let idle = f.session(&f.tablet, &f.phone).await;
    assert!(idle["NowPlayingItem"].is_null());
    assert_eq!(idle["PlayState"]["IsPaused"], false);
    assert_eq!(idle["PlayState"]["RepeatMode"], "RepeatNone");

    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, true).await;
    let playing = f.session(&f.tablet, &f.phone).await;
    assert_eq!(playing["NowPlayingItem"]["Id"], FILM);
    assert_eq!(playing["NowPlayingItem"]["Name"], "Film");
    assert_eq!(playing["DeviceId"], "phone");
    let state = &playing["PlayState"];
    assert_eq!(state["PositionTicks"], 100 * SECOND);
    assert_eq!(state["IsPaused"], true);
    assert_eq!(state["AudioStreamIndex"], 2);
    assert_eq!(state["SubtitleStreamIndex"], -1);
    assert_eq!(state["MediaSourceId"], FILM);
    assert_eq!(state["PlayMethod"], "DirectPlay");

    let before = playing["LastPlaybackCheckIn"].clone();
    f.report(&f.phone, "/Progress", 100, true).await;
    let after = f.session(&f.tablet, &f.phone).await["LastPlaybackCheckIn"].clone();
    assert_ne!(before, after, "every report is a check-in");

    f.report(&f.phone, "/Stopped", 110, false).await;
    assert!(f.session(&f.tablet, &f.phone).await["NowPlayingItem"].is_null());
}

#[tokio::test]
async fn a_session_that_no_longer_reports_plays_nothing() {
    let f = fixture("transfer_gone").await;
    f.report(&f.phone, "", 100, false).await;
    f.age_report(&f.phone, 4).await;
    assert_eq!(f.session(&f.tablet, &f.phone).await["PlayState"]["PositionTicks"], 100 * SECOND);
    f.age_report(&f.phone, 6).await;
    assert!(f.session(&f.tablet, &f.phone).await["NowPlayingItem"].is_null());

    // Players report nothing while paused, so a paused one has longer.
    f.report(&f.phone, "/Progress", 100, true).await;
    f.age_report(&f.phone, 14).await;
    assert!(!f.session(&f.tablet, &f.phone).await["NowPlayingItem"].is_null());
    f.age_report(&f.phone, 16).await;
    assert!(f.session(&f.tablet, &f.phone).await["NowPlayingItem"].is_null());
}

#[tokio::test]
async fn a_session_whose_socket_closed_for_good_plays_nothing() {
    let f = fixture("transfer_left").await;
    let playing = async || !f.session(&f.tablet, &f.phone).await["NowPlayingItem"].is_null();
    let left = |seconds| {
        let at = chrono::Utc::now() - chrono::Duration::seconds(seconds);
        f.h.state.ws_hub.note_left(&f.phone.session, at);
    };
    // It reported after the socket closed: only the usual time counts, as for one without a socket.
    left(60);
    f.report(&f.phone, "", 0, false).await;
    assert!(playing().await);

    let socket = f.connect(&f.phone).await;
    let second_tab = f.connect(&f.phone).await;
    f.report(&f.phone, "/Progress", 100, true).await;
    drop(socket);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(f.h.state.ws_hub.is_connected(&f.phone.session));
    assert!(f.h.state.ws_hub.left_at(&f.phone.session, true).is_none(), "the other tab is there");
    drop(second_tab);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(f.h.state.ws_hub.left_at(&f.phone.session, true).is_some());
    assert!(playing().await, "it has a moment to come back");
    f.age_report(&f.phone, 1).await;
    left(16);
    assert!(!playing().await);
    assert_eq!(f.position().await, 100);

    // It was only away: it is shown again, with a socket or with a report.
    let socket = f.connect(&f.phone).await;
    assert!(playing().await);
    drop(socket);
    tokio::time::sleep(Duration::from_millis(300)).await;
    left(16);
    assert!(!playing().await);
    f.report(&f.phone, "/Progress", 130, false).await;
    assert!(playing().await);
    assert_eq!(f.position().await, 130);
}

#[tokio::test]
async fn a_session_that_does_not_answer_a_stop_plays_nothing() {
    let f = fixture("transfer_no_answer").await;
    f.report(&f.phone, "", 100, false).await;
    f.command(&f.tablet, &f.phone, "Stop").await;
    let playing = async || !f.session(&f.tablet, &f.phone).await["NowPlayingItem"].is_null();
    assert!(playing().await, "it has a moment to answer");
    let at = (chrono::Utc::now() - chrono::Duration::seconds(6)).to_rfc3339();
    f.age_report(&f.phone, 1).await;
    sqlx::query("UPDATE sessions SET stop_requested_at = ? WHERE id = ?")
        .bind(at)
        .bind(&f.phone.session)
        .execute(f.h.state.db.pool())
        .await
        .unwrap();
    assert!(!playing().await);
    f.report(&f.phone, "/Progress", 110, false).await;
    assert!(playing().await, "it is there after all");
}

#[tokio::test]
async fn sessions_are_the_users_own_and_can_be_filtered() {
    let f = fixture("transfer_filters").await;
    f.report(&f.admin, "", 10, false).await;
    let own = f.sessions(&f.phone, "").await;
    assert_eq!(own.len(), 2);
    assert!(own.iter().all(|s| s["UserId"] == f.bob.as_str()));
    assert!(f.sessions(&f.admin, "").await.len() > 2, "an admin sees everyone's");

    let tablet = f.sessions(&f.phone, "?deviceId=Tablet").await;
    assert_eq!(tablet.len(), 1);
    assert_eq!(tablet[0]["Id"], f.tablet.session.as_str());

    sqlx::query("UPDATE sessions SET last_activity_date = '2026-01-01T00:00:00+00:00' WHERE id = ?")
        .bind(&f.tablet.session)
        .execute(f.h.state.db.pool())
        .await
        .unwrap();
    assert_eq!(f.sessions(&f.phone, "?activeWithinSeconds=0").await.len(), 2, "0 is no limit");
    let active = f.sessions(&f.phone, "?activeWithinSeconds=60").await;
    assert_eq!(active.len(), 1);
    assert_eq!(active[0]["Id"], f.phone.session.as_str());
}

#[tokio::test]
async fn the_list_names_the_callers_own_session() {
    let f = fixture("transfer_own").await;
    for device in [&f.phone, &f.tablet] {
        let req = Request::builder()
            .uri("/Sessions?deviceId=phone")
            .header("X-Emby-Token", &device.token)
            .body(Body::empty())
            .unwrap();
        let (st, headers, _) = f.h.send(req).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(headers["x-own-session-id"], device.session.as_str());
    }
}

#[tokio::test]
async fn commands_reach_only_the_session_they_are_for() {
    let f = fixture("transfer_commands").await;
    let mut phone = f.connect(&f.phone).await;
    let mut tablet = f.connect(&f.tablet).await;

    assert_eq!(f.command(&f.tablet, &f.phone, "Pause").await, StatusCode::NO_CONTENT);
    let msg = next(&mut phone).await.expect("the phone gets the command");
    assert_eq!(msg["MessageType"], "Playstate");
    assert_eq!(msg["Data"]["Command"], "Pause");
    assert_eq!(msg["Data"]["ControllingUserId"], f.bob.as_str());
    assert!(next(&mut tablet).await.is_none(), "the user's other session doesn't");

    // Any case, as upstream; the seek position is passed on.
    assert_eq!(f.command(&f.admin, &f.phone, "seek?seekPositionTicks=5").await, StatusCode::NO_CONTENT);
    let msg = next(&mut phone).await.expect("an admin may command every session");
    assert_eq!(msg["Data"]["Command"], "Seek");
    assert_eq!(msg["Data"]["SeekPositionTicks"], 5);
}

#[tokio::test]
async fn commands_are_refused_for_other_users_sessions() {
    let f = fixture("transfer_refused").await;
    let mut admin = f.connect(&f.admin).await;
    assert_eq!(f.command(&f.phone, &f.admin, "Stop").await, StatusCode::NOT_FOUND);
    assert!(next(&mut admin).await.is_none());
    // The same answer as for a session that doesn't exist.
    let none = Device { token: String::new(), session: "nosuchsession".into() };
    assert_eq!(f.command(&f.phone, &none, "Stop").await, StatusCode::NOT_FOUND);
    assert_eq!(f.command(&f.phone, &f.tablet, "Explode").await, StatusCode::BAD_REQUEST);
    let uri = format!("/Sessions/{}/Playing/Stop", f.phone.session);
    let (st, _) = f.h.json_req(Method::POST, &uri, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_stop_command_waits_for_a_session_that_is_away() {
    let f = fixture("transfer_pending").await;
    f.report(&f.phone, "", 0, false).await;
    f.command(&f.tablet, &f.phone, "Pause").await;
    f.command(&f.tablet, &f.phone, "Stop").await;
    let mut phone = f.connect(&f.phone).await;
    let msg = next(&mut phone).await.expect("the stop is sent on connect");
    assert_eq!(msg["Data"]["Command"], "Stop");
    assert!(next(&mut phone).await.is_none(), "a pause is not");
    drop(phone);

    // Not again once the session has stopped, nor in its next playback.
    f.report(&f.phone, "/Stopped", 5, false).await;
    assert!(next(&mut f.connect(&f.phone).await).await.is_none());
    f.report(&f.phone, "", 0, false).await;
    f.command(&f.tablet, &f.phone, "Stop").await;
    f.report(&f.phone, "", 0, false).await;
    assert!(next(&mut f.connect(&f.phone).await).await.is_none());
}

#[tokio::test]
async fn the_first_devices_last_report_counts_until_the_second_plays() {
    let f = fixture("transfer_last_report").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, false).await;
    f.command(&f.tablet, &f.phone, "Stop").await;
    f.report(&f.phone, "/Stopped", 107, false).await;
    assert_eq!(f.position().await, 107);
}

#[tokio::test]
async fn a_late_stop_report_does_not_overwrite_the_newer_position() {
    let f = fixture("transfer_late_stop").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, false).await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.tablet, "/Progress", 200, false).await;
    f.report(&f.phone, "/Stopped", 105, false).await;
    assert_eq!(f.position().await, 200);

    // The tablet's own reports go on counting, also when they go back.
    f.report(&f.tablet, "/Progress", 150, false).await;
    f.report(&f.tablet, "/Stopped", 140, false).await;
    assert_eq!(f.position().await, 140);
}

#[tokio::test]
async fn a_paused_device_does_not_overwrite_the_newer_position_until_it_plays_on() {
    let f = fixture("transfer_paused").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, true).await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.tablet, "/Stopped", 200, false).await;
    f.report(&f.phone, "/Progress", 100, true).await;
    assert_eq!(f.position().await, 200);
    f.report(&f.phone, "/Progress", 110, false).await;
    assert_eq!(f.position().await, 110);
    f.report(&f.phone, "/Stopped", 111, false).await;
    assert_eq!(f.position().await, 111);
}

#[tokio::test]
async fn a_device_that_missed_the_stop_does_not_overwrite_the_newer_position() {
    let f = fixture("transfer_missed_stop").await;
    drop(f.connect(&f.phone).await);
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, false).await;
    f.command(&f.tablet, &f.phone, "Stop").await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.tablet, "/Progress", 200, false).await;
    // Its network is back: it played on from what it had buffered, and stops when it gets the command.
    f.report(&f.phone, "/Progress", 130, false).await;
    f.report(&f.phone, "/Progress", 140, false).await;
    f.report(&f.phone, "/Stopped", 141, false).await;
    assert_eq!(f.position().await, 200);

    // What it plays next counts.
    f.report(&f.phone, "", 200, false).await;
    f.report(&f.phone, "/Progress", 210, false).await;
    assert_eq!(f.position().await, 210);
}

#[tokio::test]
async fn the_second_devices_own_pause_and_stop_count_after_a_late_report_of_the_first() {
    let f = fixture("transfer_second_pauses").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, false).await;
    f.command(&f.tablet, &f.phone, "Stop").await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.phone, "/Stopped", 107, false).await;
    // The tablet seeks and is paused and closed before its first ten seconds are over.
    f.report(&f.tablet, "/Progress", 300, true).await;
    assert_eq!(f.position().await, 300);
    f.report(&f.tablet, "/Stopped", 310, false).await;
    assert_eq!(f.position().await, 310);
}

#[tokio::test]
async fn a_progress_report_overtaken_by_the_stop_changes_nothing() {
    let f = fixture("transfer_overtaken").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.phone, "/Stopped", 105, false).await;
    f.report(&f.tablet, "/Progress", 200, false).await;
    f.report(&f.phone, "/Progress", 104, false).await;
    f.report(&f.phone, "/Stopped", 105, false).await; // sent twice
    assert_eq!(f.position().await, 200);
    assert!(f.session(&f.tablet, &f.phone).await["NowPlayingItem"].is_null());
}

#[tokio::test]
async fn a_player_that_takes_no_commands_counts_when_it_plays_on() {
    // It has no WebSocket (as the bundled web client), so it can't know that it was asked to stop.
    let f = fixture("transfer_no_socket").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, true).await;
    f.command(&f.tablet, &f.phone, "Stop").await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.tablet, "/Progress", 200, false).await;
    f.report(&f.tablet, "/Stopped", 210, false).await;
    f.report(&f.phone, "/Progress", 220, false).await;
    f.report(&f.phone, "/Stopped", 700, false).await;
    assert_eq!(f.position().await, 700);
}

#[tokio::test]
async fn going_back_to_the_first_device_makes_it_the_latest() {
    let f = fixture("transfer_back").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, true).await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.tablet, "/Progress", 190, false).await;
    f.report(&f.tablet, "/Progress", 200, true).await; // and left there
    f.report(&f.phone, "/Progress", 210, false).await;
    f.report(&f.phone, "/Progress", 400, true).await;
    f.report(&f.tablet, "/Progress", 200, true).await;
    f.report(&f.tablet, "/Stopped", 200, false).await;
    assert_eq!(f.position().await, 400);
}

#[tokio::test]
async fn reporting_the_same_place_again_is_no_playing_on() {
    let f = fixture("transfer_same_place").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, false).await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.tablet, "/Stopped", 200, false).await;
    f.report(&f.phone, "/Progress", 100, false).await;
    f.report(&f.phone, "/Stopped", 100, false).await;
    assert_eq!(f.position().await, 200);
}

#[tokio::test]
async fn a_progress_report_long_after_the_stop_does_not_overwrite_the_newer_position() {
    let f = fixture("transfer_very_late").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Stopped", 100, false).await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.tablet, "/Progress", 200, false).await;
    f.age_report(&f.phone, 1).await;
    f.report(&f.phone, "/Progress", 99, false).await;
    assert_eq!(f.position().await, 200);
}

#[tokio::test]
async fn a_new_playback_whose_start_got_lost_counts() {
    let f = fixture("transfer_lost_start").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.phone, "/Stopped", 100, false).await;
    f.report(&f.tablet, "", 100, false).await;
    f.report(&f.tablet, "/Stopped", 200, false).await;
    // Played on from a download without the network; only the end is reported.
    f.age_report(&f.phone, 6).await;
    f.report(&f.phone, "/Stopped", 800, false).await;
    assert_eq!(f.position().await, 800);
}

#[tokio::test]
async fn a_late_stop_of_the_item_before_leaves_the_one_that_plays() {
    let f = fixture("transfer_item_before").await;
    let lib = f.h.state.db.get_item_by_id(FILM).await.unwrap().unwrap().library_id;
    let other = "0000000000000000000000000000f11b";
    f.h.state.db.upsert_item(&mk_item_row(other, &lib, "Movie", "Other")).await.unwrap();
    f.report(&f.phone, "", 0, false).await;
    let body = json!({ "ItemId": other, "PositionTicks": 30 * SECOND });
    let (st, _) = f
        .h
        .json_req(Method::POST, "/Sessions/Playing/Stopped", Some(&f.phone.token), Some(body))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(f.session(&f.tablet, &f.phone).await["NowPlayingItem"]["Id"], FILM);
    let data = f.h.state.db.get_user_item_data(&f.bob, other).await.unwrap();
    assert_eq!(data.playback_position_ticks, 30 * SECOND);
}

#[tokio::test]
async fn an_item_counts_as_played_once_per_watching() {
    let f = fixture("transfer_play_count").await;
    for watching in 1..=2 {
        f.report(&f.phone, "", 0, false).await;
        for seconds in [500, 950, 960, 970] {
            f.report(&f.phone, "/Progress", seconds, false).await;
        }
        f.report(&f.phone, "/Stopped", 1000, false).await;
        let data = f.h.state.db.get_user_item_data(&f.bob, FILM).await.unwrap();
        assert!(data.played);
        assert_eq!(data.play_count, watching);
    }
}

#[tokio::test]
async fn odd_details_do_not_cost_the_report() {
    let f = fixture("transfer_odd").await;
    let body = json!({
        "ItemId": FILM, "PositionTicks": 50 * SECOND,
        "AudioStreamIndex": "2", "SubtitleStreamIndex": {}, "PlayMethod": "Magic", "MediaSourceId": null,
    });
    let (st, _) = f
        .h
        .json_req(Method::POST, "/Sessions/Playing/Progress", Some(&f.phone.token), Some(body))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let state = f.session(&f.phone, &f.phone).await["PlayState"].clone();
    assert_eq!(state["AudioStreamIndex"], 2);
    assert!(state["SubtitleStreamIndex"].is_null() && state["PlayMethod"].is_null());
}

#[tokio::test]
async fn two_people_on_one_account_both_count() {
    let f = fixture("transfer_shared").await;
    f.report(&f.phone, "", 0, false).await;
    f.report(&f.tablet, "", 0, false).await;
    f.report(&f.phone, "/Progress", 100, false).await;
    f.report(&f.tablet, "/Progress", 20, false).await;
    f.report(&f.tablet, "/Stopped", 25, false).await;
    f.report(&f.phone, "/Progress", 110, false).await;
    f.report(&f.phone, "/Stopped", 115, false).await;
    assert_eq!(f.position().await, 115);
}

#[tokio::test]
async fn a_connected_session_can_be_controlled() {
    let f = fixture("transfer_controllable").await;
    assert_eq!(f.session(&f.tablet, &f.phone).await["SupportsRemoteControl"], false);
    let _socket = f.connect(&f.phone).await;
    assert_eq!(f.session(&f.tablet, &f.phone).await["SupportsRemoteControl"], true);
    let listed = f.sessions(&f.tablet, &format!("?controllableByUserId={}", f.bob)).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["Id"], f.phone.session.as_str());
}

/// Subscribes to the sessions and gives the first list.
async fn watch(ws: &mut Socket, data: &str) -> Value {
    let start = json!({ "MessageType": "SessionsStart", "Data": data });
    ws.send(Message::Text(start.to_string().into())).await.unwrap();
    pushed(ws).await.expect("the first list")
}

/// The next list of sessions, if one comes soon.
async fn pushed(ws: &mut Socket) -> Option<Value> {
    let message = next(ws).await?;
    assert_eq!(message["MessageType"], "Sessions", "{message}");
    Some(message)
}

fn listed<'a>(message: &'a Value, device: &Device) -> &'a Value {
    let sessions = message["Data"].as_array().unwrap();
    sessions.iter().find(|s| s["Id"] == device.session.as_str()).expect("session is listed")
}

fn seconds(session: &Value) -> i64 {
    session["PlayState"]["PositionTicks"].as_i64().unwrap() / SECOND
}

#[tokio::test]
async fn a_subscribed_socket_gets_the_sessions_after_every_change() {
    let f = fixture("transfer_push").await;
    let mut home = f.connect(&f.tablet).await;
    let first = watch(&mut home, "0,500").await;
    assert_eq!(first["OwnSessionId"], f.tablet.session.as_str());
    assert!(listed(&first, &f.phone)["NowPlayingItem"].is_null());
    // The same as from the route, but for when the caller was last active.
    let mut from_route = f.sessions(&f.tablet, "").await;
    let mut from_socket = first["Data"].as_array().unwrap().clone();
    for session in from_route.iter_mut().chain(&mut from_socket) {
        session["LastActivityDate"].take();
    }
    assert_eq!(from_socket, from_route);
    assert!(pushed(&mut home).await.is_none(), "nothing changed");

    // Nothing was sent for a while, so a change comes at once.
    let asked = std::time::Instant::now();
    f.report(&f.phone, "", 5, false).await;
    let playing = pushed(&mut home).await.unwrap();
    assert!(asked.elapsed() < Duration::from_millis(400), "{:?}", asked.elapsed());
    assert_eq!(listed(&playing, &f.phone)["NowPlayingItem"]["Id"], FILM);

    // Several within the interval come as one, with the state after the last.
    for at in 10..20 {
        f.report(&f.phone, "/Progress", at, false).await;
    }
    f.report(&f.phone, "/Progress", 20, true).await;
    let paused = pushed(&mut home).await.unwrap();
    assert_eq!(seconds(listed(&paused, &f.phone)), 20);
    assert_eq!(listed(&paused, &f.phone)["PlayState"]["IsPaused"], true);
    assert!(pushed(&mut home).await.is_none());

    f.report(&f.phone, "/Stopped", 21, false).await;
    let stopped = pushed(&mut home).await.unwrap();
    assert!(listed(&stopped, &f.phone)["NowPlayingItem"].is_null());

    // A session that signs in or out changes the list too.
    let (laptop, _) = sign_in(&f.h, "bob", "bob-pw", "laptop").await;
    let more = pushed(&mut home).await.unwrap();
    assert_eq!(listed(&more, &laptop)["DeviceId"], "laptop");
    f.h.json_req(Method::POST, "/Sessions/Logout", Some(&laptop.token), None).await;
    let fewer = pushed(&mut home).await.unwrap();
    assert_eq!(fewer["Data"].as_array().unwrap().len(), first["Data"].as_array().unwrap().len());

    home.send(Message::Text(json!({ "MessageType": "SessionsStop" }).to_string().into()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.report(&f.phone, "", 0, false).await;
    assert!(next(&mut home).await.is_none(), "it ended the subscription");
}

#[tokio::test]
async fn a_socket_is_sent_only_the_sessions_its_user_sees() {
    let f = fixture("transfer_push_users").await;
    let mut unsubscribed = f.connect(&f.tablet).await;
    let mut bobs = f.connect(&f.tablet).await;
    let mut admins = f.connect(&f.admin).await;
    // Odd data stands for the default.
    let first = watch(&mut bobs, "soon").await;
    assert!(first["Data"].as_array().unwrap().iter().all(|s| s["UserId"] == f.bob.as_str()));
    let all = watch(&mut admins, "0,500").await;
    listed(&all, &f.admin);
    listed(&all, &f.phone);

    f.report(&f.admin, "", 10, false).await;
    assert_eq!(seconds(listed(&pushed(&mut admins).await.unwrap(), &f.admin)), 10);
    assert!(pushed(&mut bobs).await.is_none(), "not one of bob's sessions");
    f.report(&f.phone, "", 30, false).await;
    assert_eq!(seconds(listed(&pushed(&mut admins).await.unwrap(), &f.phone)), 30);
    assert_eq!(seconds(listed(&pushed(&mut bobs).await.unwrap(), &f.phone)), 30);
    assert!(next(&mut unsubscribed).await.is_none());
}

#[tokio::test]
async fn a_signed_out_session_is_sent_nothing_more() {
    let f = fixture("transfer_push_signed_out").await;
    let mut home = f.connect(&f.tablet).await;
    watch(&mut home, "0,500").await;
    let mut admins = f.connect(&f.admin).await;
    watch(&mut admins, "0,500").await;
    f.h.json_req(Method::POST, "/Sessions/Logout", Some(&f.tablet.token), None).await;
    pushed(&mut admins).await.expect("the list without it");
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match home.next().await {
                Some(Ok(Message::Text(text))) => panic!("sent {text}"),
                Some(Ok(_)) => {}
                _ => break,
            }
        }
    });
    ended.await.expect("the socket is closed");
}

#[tokio::test]
async fn a_player_that_is_gone_is_pushed_once_its_time_is_over() {
    let f = fixture("transfer_push_lapses").await;
    f.report(&f.phone, "", 30, false).await;
    // Its last player's socket closed 13 seconds ago; it has 15 to come back.
    let at = |ago| chrono::Utc::now() - chrono::Duration::seconds(ago);
    f.h.state.ws_hub.note_left(&f.phone.session, at(13));
    f.age_report(&f.phone, 1).await;
    let mut home = f.connect(&f.tablet).await;
    let first = watch(&mut home, "0,500").await;
    assert_eq!(listed(&first, &f.phone)["NowPlayingItem"]["Id"], FILM);
    let later = async {
        loop {
            if let Some(list) = pushed(&mut home).await {
                break list;
            }
        }
    };
    let later = tokio::time::timeout(Duration::from_secs(5), later).await.expect("a list");
    assert!(listed(&later, &f.phone)["NowPlayingItem"].is_null());
}

#[tokio::test]
async fn a_home_page_neither_takes_commands_nor_keeps_a_playback_alive() {
    let f = fixture("transfer_push_role").await;
    let remote = async || f.session(&f.tablet, &f.phone).await["SupportsRemoteControl"] == true;
    let uses_socket = async || {
        f.h.state.db.get_session_by_id(&f.phone.session).await.unwrap().unwrap().uses_socket
    };
    let mut home = f.connect(&f.phone).await;
    watch(&mut home, "0,500").await;
    assert!(!remote().await);
    assert!(f.sessions(&f.tablet, "?controllableByUserId=x").await.is_empty());
    assert!(!uses_socket().await);

    // A second tab plays, and dies: the home page of the first doesn't hold its playback.
    let player = f.connect(&f.phone).await;
    assert!(remote().await);
    f.report(&f.phone, "", 30, false).await;
    drop(player);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!remote().await);
    assert!(uses_socket().await);
    let left = f.h.state.ws_hub.left_at(&f.phone.session, true).expect("its player left");

    // Its player hasn't had this stop. No home page gets it, open or new.
    f.command(&f.tablet, &f.phone, "Stop").await;
    assert_eq!(next(&mut home).await.unwrap()["MessageType"], "Sessions");
    drop(home);
    let mut home = f.connect(&f.phone).await;
    watch(&mut home, "0,500").await;
    assert!(next(&mut home).await.is_none());
    assert_eq!(f.h.state.ws_hub.left_at(&f.phone.session, true), Some(left));
    let mut player = f.connect(&f.phone).await;
    assert_eq!(next(&mut player).await.unwrap()["Data"]["Command"], "Stop");
    drop(home);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(remote().await, "the player's socket is still open");
}

#[tokio::test]
async fn a_socket_that_no_longer_watches_becomes_a_players() {
    let f = fixture("transfer_push_one_socket").await;
    let mut only = f.connect(&f.phone).await;
    watch(&mut only, "0,500").await;
    only.send(Message::Text(json!({ "MessageType": "SessionsStop" }).to_string().into()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!f.h.state.ws_hub.is_connected(&f.phone.session), "it may be about to close");
    f.report(&f.phone, "", 30, false).await;
    f.command(&f.tablet, &f.phone, "Stop").await;
    tokio::time::sleep(Duration::from_millis(4000)).await;
    assert_eq!(next(&mut only).await.unwrap()["Data"]["Command"], "Stop", "it was held");
    assert!(f.h.state.ws_hub.is_connected(&f.phone.session));
}

#[tokio::test]
async fn a_takeover_tells_the_player_who_took_it_over() {
    let f = fixture("transfer_taken_over").await;
    let mut player = f.connect(&f.phone).await;
    let by_tablet = json!({ "DeviceName": "tablet", "Client": "Test", "DeviceId": "tablet" });

    // Whatever the request says of its device: its session counts.
    f.report(&f.phone, "", 30, false).await;
    let uri = format!(
        "/Sessions/{}/Playing/Stop?takenOver=true&deviceName=Fake&TakenOverBy=Fake",
        f.phone.session
    );
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(
            "Authorization",
            format!(
                r#"MediaBrowser Client="Fake", Device="Fake", DeviceId="Fake", Version="1", Token="{}""#,
                f.tablet.token
            ),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "TakenOverBy": { "DeviceName": "Fake" } }).to_string()))
        .unwrap();
    assert_eq!(f.h.send(req).await.0, StatusCode::NO_CONTENT);
    let stop = next(&mut player).await.unwrap();
    assert_eq!(stop["Data"]["Command"], "Stop");
    assert_eq!(stop["Data"]["TakenOverBy"], by_tablet);
    assert!(!stop.to_string().contains(&f.tablet.session), "{stop}");
    assert_eq!(f.session(&f.phone, &f.tablet).await["DeviceName"], "tablet");

    // It is held for a player that was away.
    drop(player);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut player = f.connect(&f.phone).await;
    assert_eq!(next(&mut player).await.unwrap()["Data"]["TakenOverBy"], by_tablet);

    // The next playback, and a stop that takes nothing over, know nothing of it.
    f.report(&f.phone, "/Stopped", 30, false).await;
    f.report(&f.phone, "", 0, false).await;
    f.command(&f.tablet, &f.phone, "Pause?takenOver=true").await;
    assert!(next(&mut player).await.unwrap()["Data"].get("TakenOverBy").is_none());
    f.command(&f.tablet, &f.phone, "Stop").await;
    assert!(next(&mut player).await.unwrap()["Data"].get("TakenOverBy").is_none());
    let mut player = f.connect(&f.phone).await;
    let held = next(&mut player).await.unwrap();
    assert_eq!(held["Data"], json!({ "Command": "Stop" }));
}

#[tokio::test]
async fn a_client_can_give_its_session_a_new_device_name() {
    let f = fixture("transfer_rename").await;
    let capabilities = async |device: &str| {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/Sessions/Capabilities/Full")
            .header(
                "Authorization",
                format!(r#"MediaBrowser Client="Test"{device}, Token="{}""#, f.phone.token),
            )
            .body(Body::empty())
            .unwrap();
        assert_eq!(f.h.send(req).await.0, StatusCode::NO_CONTENT);
    };
    capabilities(r#", Device="Chrome on macOS""#).await;
    assert_eq!(f.session(&f.tablet, &f.phone).await["DeviceName"], "Chrome on macOS");
    assert_eq!(f.session(&f.tablet, &f.tablet).await["DeviceName"], "tablet");
    capabilities("").await;
    assert_eq!(f.session(&f.tablet, &f.phone).await["DeviceName"], "Chrome on macOS");
}
