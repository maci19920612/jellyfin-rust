use std::time::{Duration, SystemTime};

use axum::body::Body;
use http::{Method, Request, StatusCode};
use jf_auth::stream_token::{mint, verify, StreamScope};
use serde_json::{json, Value};

use crate::common::{mk_item_row, ScratchDir, TestHarness};

const ITEM_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ITEM_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const CHANNEL: &str = "cccccccccccccccccccccccccccccccc";

struct Fixture {
    h: TestHarness,
    admin_tok: String,
    admin_id: String,
    _media: ScratchDir,
}

/// Movies A and B in one library, each with a file (`movie-<id>`) and a poster
/// (`poster-<id>`).
async fn setup(name: &str) -> Fixture {
    let media = ScratchDir::new(name);
    let h = TestHarness::new_with_media(name, media.path().to_path_buf()).await;
    let (admin_tok, admin_id) = h.complete_setup_and_login().await;
    let db = &h.state.db;
    let lib = db
        .create_library("Movies", "movies", &[media.path().to_string_lossy().to_string()])
        .await
        .unwrap();
    for id in [ITEM_A, ITEM_B] {
        let file = media.path().join(format!("{id}.mkv"));
        std::fs::write(&file, format!("movie-{id}")).unwrap();
        let poster = media.path().join(format!("{id}.jpg"));
        std::fs::write(&poster, format!("poster-{id}")).unwrap();
        let mut row = mk_item_row(id, &lib.id, "Movie", id);
        row.path = Some(file.to_string_lossy().to_string());
        db.upsert_item(&row).await.unwrap();
        db.upsert_item_image(id, "Primary", &poster.to_string_lossy())
            .await
            .unwrap();
    }
    Fixture {
        h,
        admin_tok,
        admin_id,
        _media: media,
    }
}

/// Like `setup`, but A and B are real two-second videos (copies of one clip) that can be
/// transcoded to HLS. They have no posters.
async fn setup_videos(name: &str) -> Fixture {
    let media = ScratchDir::new(name);
    let h = TestHarness::new_with_media(name, media.path().to_path_buf()).await;
    let (admin_tok, admin_id) = h.complete_setup_and_login().await;
    let clip = media.path().join("a.mkv");
    assert!(crate::common::generate_mkv_fixture(&clip), "ffmpeg fixture");
    std::fs::copy(&clip, media.path().join("b.mkv")).unwrap();
    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &[media.path().to_string_lossy().to_string()])
        .await
        .unwrap();
    let probed = jf_media::probe_file(&clip).await.unwrap();
    for (id, file) in [(ITEM_A, "a.mkv"), (ITEM_B, "b.mkv")] {
        let mut item = mk_item_row(id, &lib.id, "Movie", id);
        item.path = Some(media.path().join(file).to_string_lossy().to_string());
        item.container = probed.container.clone();
        item.media_streams_json = serde_json::to_string(&probed.streams).unwrap();
        h.state.db.upsert_item(&item).await.unwrap();
    }
    Fixture {
        h,
        admin_tok,
        admin_id,
        _media: media,
    }
}

/// GET `uri` with no credentials other than those in its query.
async fn get(h: &TestHarness, uri: &str) -> (StatusCode, String) {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let (st, _, body) = h.send(req).await;
    (st, String::from_utf8_lossy(&body).to_string())
}

/// GET `uri` with session `tok` in a header.
async fn get_as(h: &TestHarness, tok: &str, uri: &str) -> (StatusCode, String) {
    let req = Request::builder()
        .uri(uri)
        .header("X-Emby-Token", tok)
        .body(Body::empty())
        .unwrap();
    let (st, _, body) = h.send(req).await;
    (st, String::from_utf8_lossy(&body).to_string())
}

/// The first URI line of an HLS playlist.
fn first_uri(playlist: &str) -> String {
    playlist
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .expect("a URI line")
        .to_string()
}

/// Every stream token in `body`.
fn tokens_in(body: &str) -> Vec<&str> {
    body.split("stream_token=")
        .skip(1)
        .map(|rest| rest.split(|c: char| c == '&' || c.is_whitespace()).next().unwrap())
        .collect()
}

/// Starts play session `psid` of `item` for the holder of session `tok`.
async fn start_session(h: &TestHarness, tok: &str, item: &str, psid: &str) {
    let (st, body) = get_as(h, tok, &format!("/Videos/{item}/hls/{psid}/main.m3u8")).await;
    assert_eq!(st, StatusCode::OK, "{body}");
}

async fn stop_session(h: &TestHarness, tok: &str, psid: &str) {
    let uri = format!("/Videos/ActiveEncodings?playSessionId={psid}");
    let (st, _) = h.json_req(Method::DELETE, &uri, Some(tok), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

/// POSTs `uri` with session `tok`; returns the token it mints, checking its lifetime.
async fn mint_via(h: &TestHarness, tok: &str, uri: &str, ttl_secs: u64) -> String {
    let (st, body) = h.json_req(Method::POST, uri, Some(tok), None).await;
    assert_eq!(st, StatusCode::OK, "POST {uri}: {body}");
    assert_eq!(body["ExpiresInSeconds"], json!(ttl_secs), "POST {uri}");
    let token = body["StreamToken"].as_str().expect("StreamToken").to_string();
    assert!(!token.contains(tok), "the session token leaked into the stream token");
    token
}

async fn item_token(h: &TestHarness, tok: &str, item_id: &str) -> String {
    mint_via(h, tok, &format!("/Items/{item_id}/StreamToken"), 21_600).await
}

/// Media routes of `id` other than images, each serving its file (or playlist) with a session.
fn media_uris(id: &str) -> Vec<String> {
    vec![
        format!("/Videos/{id}/stream"),
        format!("/Videos/{id}/stream.mkv"),
        format!("/Audio/{id}/stream"),
        format!("/Audio/{id}/stream.mp3"),
        format!("/Audio/{id}/universal"),
        format!("/Videos/{id}/master.m3u8"),
        format!("/Videos/{id}/transcode.mp4"),
        format!("/Videos/{id}/hls/0123456789abcdef0123456789abcdef/main.m3u8"),
        format!("/Videos/{id}/{id}/Subtitles/0/Stream.vtt"),
    ]
}

fn with_token(uri: &str, token: &str) -> String {
    format!("{uri}?stream_token={token}")
}

/// Creates the non-admin user `name` and returns (id, session token).
async fn make_user(fx: &Fixture, name: &str) -> (String, String) {
    let h = &fx.h;
    let (st, user) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&fx.admin_tok),
            Some(json!({ "Name": name, "Password": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, auth) = h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": name, "Pw": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    (
        user["Id"].as_str().unwrap().to_string(),
        auth["AccessToken"].as_str().unwrap().to_string(),
    )
}

async fn set_policy(fx: &Fixture, uid: &str, policy: Value) {
    let (st, _) = fx
        .h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&fx.admin_tok),
            Some(policy),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn stream_token_scoped_to_item() {
    let fx = setup("tokens_scoped").await;
    let h = &fx.h;
    let tok = item_token(h, &fx.admin_tok, ITEM_A).await;

    let (st, body) = get(h, &with_token(&format!("/Videos/{ITEM_A}/stream"), &tok)).await;
    assert_eq!((st, body.as_str()), (StatusCode::OK, format!("movie-{ITEM_A}").as_str()));
    // Item ids match however the client spells them.
    let spelled = "AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA";
    let (st, _) = get(h, &with_token(&format!("/Audio/{spelled}/stream"), &tok)).await;
    assert_eq!(st, StatusCode::OK);
    // An item token also covers that item's images.
    let uri = with_token(&format!("/Items/{ITEM_A}/Images/Primary"), &tok);
    let (st, body) = get(h, &uri).await;
    assert_eq!((st, body.as_str()), (StatusCode::OK, format!("poster-{ITEM_A}").as_str()));

    let mut refused = media_uris(ITEM_B);
    refused.extend([
        format!("/Items/{ITEM_B}/Images/Primary"),
        format!("/Items/{ITEM_B}/Images/Primary/0"),
        format!("/Items/{ITEM_B}/Cast/0/Image"),
        format!("/LiveTv/Channels/{ITEM_B}/stream"),
        // Routes other than media ones take no stream token at all.
        format!("/Items/{ITEM_A}"),
        format!("/Items/{ITEM_A}/PlaybackInfo"),
        format!("/Audio/{ITEM_A}/Lyrics"),
        "/Users/Me".to_string(),
    ]);
    for uri in refused {
        let (st, _) = get(h, &with_token(&uri, &tok)).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "GET {uri}");
    }

    let (st, _) = h
        .json_req(Method::POST, "/Items/dddd/StreamToken", Some(&fx.admin_tok), None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h
        .json_req(Method::POST, &format!("/Items/{ITEM_A}/StreamToken"), None, None)
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn stream_token_expired_rejected() {
    let fx = setup("tokens_expired").await;
    let h = &fx.h;
    let scope = StreamScope::Item(ITEM_A.to_string());
    let expired = mint(&h.state.stream_token_secret, &fx.admin_id, &scope, Duration::ZERO);
    let forged = mint(b"not the server secret", &fx.admin_id, &scope, Duration::from_secs(60));
    let valid = mint(&h.state.stream_token_secret, &fx.admin_id, &scope, Duration::from_secs(60));

    let uri = format!("/Videos/{ITEM_A}/stream");
    assert_eq!(get(h, &with_token(&uri, &valid)).await.0, StatusCode::OK);
    for tok in [expired.as_str(), forged.as_str(), "st1.garbage", "x"] {
        assert_eq!(get(h, &with_token(&uri, tok)).await.0, StatusCode::UNAUTHORIZED, "{tok}");
    }
    assert_eq!(get(h, &uri).await.0, StatusCode::UNAUTHORIZED, "no credentials");
}

#[tokio::test]
async fn stream_token_wrong_user_access() {
    let fx = setup("tokens_wrong_user").await;
    let h = &fx.h;
    let kids = h
        .state
        .db
        .create_library("Kids", "movies", &["/media/kids".to_string()])
        .await
        .unwrap();
    let (uid, kid_tok) = make_user(&fx, "kid").await;
    let tok = item_token(h, &kid_tok, ITEM_A).await;
    let stream = with_token(&format!("/Videos/{ITEM_A}/stream"), &tok);
    let image = with_token(&format!("/Items/{ITEM_A}/Images/Primary"), &tok);
    assert_eq!(get(h, &stream).await.0, StatusCode::OK);

    // The library is taken away after the token was minted.
    set_policy(
        &fx,
        &uid,
        json!({ "IsAdministrator": false, "IsDisabled": false,
                "EnableAllFolders": false, "EnabledFolders": [kids.id] }),
    )
    .await;
    assert_eq!(get(h, &stream).await.0, StatusCode::NOT_FOUND);
    assert_eq!(get(h, &image).await.0, StatusCode::NOT_FOUND);
    let (st, _) = h
        .json_req(Method::POST, &format!("/Items/{ITEM_B}/StreamToken"), Some(&kid_tok), None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // A disabled user's tokens stop working even for items they may see.
    set_policy(
        &fx,
        &uid,
        json!({ "IsAdministrator": false, "IsDisabled": true, "EnableAllFolders": true }),
    )
    .await;
    assert_eq!(get(h, &stream).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn session_api_key_still_streams() {
    let fx = setup("tokens_session").await;
    let h = &fx.h;
    let (st, body) = h
        .json_req(Method::POST, "/Auth/Keys?app=Tokens", Some(&fx.admin_tok), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let api_key = body["AccessToken"].as_str().unwrap().to_string();

    let stream = format!("/Videos/{ITEM_A}/stream");
    let image = format!("/Items/{ITEM_A}/Images/Primary");
    for uri in [
        format!("{stream}?api_key={}", fx.admin_tok),
        format!("{stream}?ApiKey={api_key}"),
        format!("{image}?api_key={}", fx.admin_tok),
        format!("{image}?api_key={api_key}"),
    ] {
        assert_eq!(get(h, &uri).await.0, StatusCode::OK, "GET {uri}");
    }
    for tok in [&fx.admin_tok, &api_key] {
        let req = Request::builder()
            .uri(&stream)
            .header("X-Emby-Token", tok.as_str())
            .body(Body::empty())
            .unwrap();
        assert_eq!(h.send(req).await.0, StatusCode::OK);
    }
    // A bad session token fails as before.
    assert_eq!(
        get(h, &format!("{stream}?api_key=wrong")).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn hls_segments_use_stream_token() {
    let fx = setup_videos("tokens_hls").await;
    let (h, session) = (&fx.h, fx.admin_tok.as_str());
    let assert_clean = |what: &str, body: &str| {
        assert!(body.contains("stream_token="), "{what}: {body}");
        assert!(!body.contains(session), "{what} carries the session token: {body}");
        assert!(!body.contains("api_key"), "{what}: {body}");
    };

    // Safari sends the session token in the master playlist's URL.
    let psid = "tokenshls0001";
    let uri = format!("/Videos/{ITEM_A}/master.m3u8?api_key={session}&playSessionId={psid}");
    let (st, master) = get(h, &uri).await;
    assert_eq!(st, StatusCode::OK, "{master}");
    assert_clean("master playlist", &master);

    let (st, playlist) = get(h, &first_uri(&master)).await;
    assert_eq!(st, StatusCode::OK, "{playlist}");
    assert_clean("variant playlist", &playlist);
    let segment = first_uri(&playlist);
    assert!(segment.contains(".ts?stream_token="), "{segment}");
    let bare = playlist.lines().find(|l| l.trim().ends_with(".ts"));
    assert_eq!(bare, None, "a segment line without a token");

    let (st, _) = get(h, &format!("/Videos/{ITEM_A}/hls/{psid}/{segment}")).await;
    assert_eq!(st, StatusCode::OK);
    // The playlist's token is scoped to this item.
    let token = segment.split_once("stream_token=").unwrap().1;
    let (st, _) = get(h, &with_token(&format!("/Videos/{ITEM_B}/stream"), token)).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // A master playlist fetched with the session in a header gets a stream token too.
    let uri = format!("/Videos/{ITEM_A}/master.m3u8?playSessionId={psid}");
    let (st, master) = get_as(h, session, &uri).await;
    assert_eq!(st, StatusCode::OK);
    assert_clean("master playlist (header auth)", &master);

    stop_session(h, session, psid).await;
}

#[tokio::test]
async fn hls_session_bound_to_item_and_owner() {
    let fx = setup_videos("tokens_hls_bound").await;
    let h = &fx.h;
    let admin_a = item_token(h, &fx.admin_tok, ITEM_A).await;

    // The admin's session for B serves nothing as A, to A's token or to the admin's session.
    start_session(h, &fx.admin_tok, ITEM_B, "adminsessionb").await;
    for file in ["main.m3u8", "seg_00000.ts"] {
        let uri = format!("/Videos/{ITEM_A}/hls/adminsessionb/{file}");
        let (st, body) = get(h, &with_token(&uri, &admin_a)).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri}: {body}");
        assert!(body.contains("\"error\""), "{uri} served B: {body}");
        let (st, body) = get_as(h, &fx.admin_tok, &uri).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri} with the session: {body}");
    }

    // Kid's session for A opens to kid only, not to another user's or an admin's token.
    let (_, kid_tok) = make_user(&fx, "kid").await;
    let (_, lee_tok) = make_user(&fx, "lee").await;
    start_session(h, &kid_tok, ITEM_A, "kidsessiona").await;
    let lee_a = item_token(h, &lee_tok, ITEM_A).await;
    let kid_a = item_token(h, &kid_tok, ITEM_A).await;
    for file in ["main.m3u8", "seg_00000.ts"] {
        let uri = format!("/Videos/{ITEM_A}/hls/kidsessiona/{file}");
        for (who, tok) in [("lee", &lee_a), ("admin", &admin_a)] {
            let (st, body) = get(h, &with_token(&uri, tok)).await;
            assert_eq!(st, StatusCode::FORBIDDEN, "{who}'s token on {uri}: {body}");
        }
        assert_eq!(get_as(h, &lee_tok, &uri).await.0, StatusCode::FORBIDDEN, "lee: {uri}");
        assert_eq!(get(h, &with_token(&uri, &kid_a)).await.0, StatusCode::OK, "kid: {uri}");
        // An admin's session keeps its access to every user's sessions.
        assert_eq!(get_as(h, &fx.admin_tok, &uri).await.0, StatusCode::OK, "admin: {uri}");
    }

    for psid in ["adminsessionb", "kidsessiona"] {
        stop_session(h, &fx.admin_tok, psid).await;
    }
}

#[tokio::test]
async fn hls_tokens_do_not_outlive_presented_token() {
    let fx = setup_videos("tokens_hls_ttl").await;
    let h = &fx.h;
    let secret = &h.state.stream_token_secret;
    let expiry = |tok: &str| {
        verify(secret, tok, SystemTime::now())
            .expect("a valid token")
            .expires_at
    };
    let scope = StreamScope::Item(ITEM_A.to_string());
    let presented = mint(secret, &fx.admin_id, &scope, Duration::from_secs(60));
    let limit = expiry(&presented);

    let psid = "tokensttl0001";
    let uri = format!("/Videos/{ITEM_A}/master.m3u8?stream_token={presented}&playSessionId={psid}");
    let (st, master) = get(h, &uri).await;
    assert_eq!(st, StatusCode::OK, "{master}");
    // The variant playlist is fetched with the master playlist's token.
    let (st, variant) = get(h, &first_uri(&master)).await;
    assert_eq!(st, StatusCode::OK, "{variant}");
    for (what, body) in [("master", &master), ("variant", &variant)] {
        let tokens = tokens_in(body);
        assert!(!tokens.is_empty(), "{what}: {body}");
        for tok in tokens {
            assert!(expiry(tok) <= limit, "a {what} playlist token outlives the presented one");
        }
    }

    // A session still gets the full lifetime.
    let uri = format!("/Videos/{ITEM_A}/master.m3u8?playSessionId={psid}");
    let (st, master) = get_as(h, &fx.admin_tok, &uri).await;
    assert_eq!(st, StatusCode::OK);
    let full = expiry(tokens_in(&master)[0]);
    assert!(full > SystemTime::now() + Duration::from_secs(21_000));

    stop_session(h, &fx.admin_tok, psid).await;
}

#[tokio::test]
async fn image_token_only_images() {
    let fx = setup("tokens_images").await;
    let h = &fx.h;
    let tok = mint_via(h, &fx.admin_tok, "/Auth/ImageToken", 86_400).await;

    for (uri, want) in [
        (format!("/Items/{ITEM_A}/Images/Primary"), format!("poster-{ITEM_A}")),
        (format!("/Items/{ITEM_B}/Images/Primary/0"), format!("poster-{ITEM_B}")),
    ] {
        let (st, body) = get(h, &with_token(&uri, &tok)).await;
        assert_eq!((st, body), (StatusCode::OK, want), "GET {uri}");
    }
    let mut refused = media_uris(ITEM_A);
    refused.push(format!("/LiveTv/Channels/{CHANNEL}/stream"));
    for uri in refused {
        let (st, _) = get(h, &with_token(&uri, &tok)).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "GET {uri}");
    }
    let (st, _) = h.json_req(Method::POST, "/Auth/ImageToken", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

/// Serves `b"TSDATA"` as video/mp2t on an ephemeral loopback port.
async fn spawn_ts_server() -> std::net::SocketAddr {
    let app = axum::Router::new().route(
        "/live.ts",
        axum::routing::get(|| async { ([("content-type", "video/mp2t")], "TSDATA") }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

#[tokio::test]
async fn stream_token_for_live_tv_channel() {
    let fx = setup("tokens_livetv").await;
    let h = &fx.h;
    let addr = spawn_ts_server().await;
    let tuner = h
        .state
        .db
        .create_tuner_host("m3u", "http://example.invalid/p.m3u", None)
        .await
        .unwrap();
    let channel = jf_db::LiveTvChannelRow {
        id: CHANNEL.to_string(),
        tuner_host_id: tuner.id.clone(),
        name: "Chan".into(),
        channel_number: Some("1".into()),
        stream_url: format!("http://{addr}/live.ts"),
        logo_url: None,
        group_title: None,
        tvg_id: None,
    };
    h.state
        .db
        .replace_channels_for_tuner(&tuner.id, &[channel])
        .await
        .unwrap();
    let (_, kid_tok) = make_user(&fx, "kid").await;

    // Any signed-in user may watch a channel, so any may get a token for one.
    let tok = item_token(h, &kid_tok, CHANNEL).await;
    let proxy = format!("/LiveTv/Channels/{CHANNEL}/stream");
    let (st, body) = get(h, &with_token(&proxy, &tok)).await;
    assert_eq!((st, body.as_str()), (StatusCode::OK, "TSDATA"));
    let (st, _) = get(h, &format!("{proxy}?api_key={kid_tok}")).await;
    assert_eq!(st, StatusCode::OK);

    let item_tok = item_token(h, &kid_tok, ITEM_A).await;
    assert_eq!(get(h, &with_token(&proxy, &item_tok)).await.0, StatusCode::UNAUTHORIZED);
    let uri = with_token(&format!("/Videos/{ITEM_A}/stream"), &tok);
    assert_eq!(get(h, &uri).await.0, StatusCode::UNAUTHORIZED);
}
