mod common;

use axum::body::Body;
use http::{Method, Request, StatusCode};
use serde_json::{json, Value};

use common::{mk_item_row, ScratchDir, TestHarness};

async fn make_user(h: &TestHarness, tok: &str, name: &str) -> String {
    let (st, user) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(tok),
            Some(json!({ "Name": name, "Password": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    user["Id"].as_str().unwrap().to_string()
}

async fn get_policy(h: &TestHarness, tok: &str, uid: &str) -> Value {
    let (st, user) = h
        .json_req(Method::GET, &format!("/Users/{uid}"), Some(tok), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    user["Policy"].clone()
}

#[tokio::test]
async fn existing_users_default_to_all_libraries() {
    let h = TestHarness::new("access_defaults").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let uid = make_user(&h, &tok, "bob").await;
    let policy = get_policy(&h, &tok, &uid).await;
    assert_eq!(policy["EnableAllFolders"], json!(true));
    assert_eq!(policy["EnabledFolders"], json!([]));
    assert!(policy["MaxParentalRating"].is_null());
}

#[tokio::test]
async fn policy_roundtrip() {
    let h = TestHarness::new("access_roundtrip").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let uid = make_user(&h, &tok, "bob").await;
    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &["/media".to_string()])
        .await
        .unwrap();

    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&tok),
            Some(json!({
                "IsAdministrator": false,
                "IsDisabled": false,
                "EnableAllFolders": false,
                "EnabledFolders": [lib.id],
                "MaxParentalRating": 13
            })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let policy = get_policy(&h, &tok, &uid).await;
    assert_eq!(policy["EnableAllFolders"], json!(false));
    assert_eq!(policy["EnabledFolders"], json!([lib.id]));
    assert_eq!(policy["MaxParentalRating"], json!(13));

    // Absent fields keep the stored values.
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&tok),
            Some(json!({ "IsAdministrator": false, "IsDisabled": false })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let policy = get_policy(&h, &tok, &uid).await;
    assert_eq!(policy["EnableAllFolders"], json!(false));
    assert_eq!(policy["EnabledFolders"], json!([lib.id]));
    assert_eq!(policy["MaxParentalRating"], json!(13));
}

#[tokio::test]
async fn policy_null_clears_max_rating() {
    let h = TestHarness::new("access_null_clears").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let uid = make_user(&h, &tok, "bob").await;
    for (body, want) in [
        (json!({ "MaxParentalRating": 10 }), json!(10)),
        (json!({ "MaxParentalRating": null }), Value::Null),
    ] {
        let (st, _) = h
            .json_req(
                Method::POST,
                &format!("/Users/{uid}/Policy"),
                Some(&tok),
                Some(body),
            )
            .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert_eq!(get_policy(&h, &tok, &uid).await["MaxParentalRating"], want);
    }
}

async fn post_policy(h: &TestHarness, tok: &str, uid: &str, body: Value) -> StatusCode {
    h.json_req(Method::POST, &format!("/Users/{uid}/Policy"), Some(tok), Some(body))
        .await
        .0
}

#[tokio::test]
async fn policy_access_keys_keep_admin_and_disabled_flags() {
    let h = TestHarness::new("access_keep_flags").await;
    let (tok, admin_id) = h.complete_setup_and_login().await;
    let bob = make_user(&h, &tok, "bob").await;
    let carol = make_user(&h, &tok, "carol").await;
    let promote = json!({ "IsAdministrator": true, "IsDisabled": false });
    assert_eq!(post_policy(&h, &tok, &bob, promote).await, StatusCode::NO_CONTENT);
    let disable = json!({ "IsAdministrator": false, "IsDisabled": true });
    assert_eq!(post_policy(&h, &tok, &carol, disable).await, StatusCode::NO_CONTENT);

    // What the dashboard's Library Access and Parental Control tabs send.
    let access = json!({ "EnableAllFolders": true, "EnabledFolders": [], "MaxParentalRating": 12 });
    for uid in [&admin_id, &bob, &carol] {
        let st = post_policy(&h, &tok, uid, access.clone()).await;
        assert_eq!(st, StatusCode::NO_CONTENT, "{uid}");
    }
    let want = [(&admin_id, true, false), (&bob, true, false), (&carol, false, true)];
    for (uid, admin, disabled) in want {
        let policy = get_policy(&h, &tok, uid).await;
        assert_eq!(policy["IsAdministrator"], json!(admin), "{uid}");
        assert_eq!(policy["IsDisabled"], json!(disabled), "{uid}");
        assert_eq!(policy["MaxParentalRating"], json!(12), "{uid}");
    }
}

#[tokio::test]
async fn policy_refuses_to_remove_the_last_enabled_admin() {
    let h = TestHarness::new("access_last_admin").await;
    let (tok, admin_id) = h.complete_setup_and_login().await;
    let demote = json!({ "IsAdministrator": false });
    let disable = json!({ "IsDisabled": true });
    for body in [demote.clone(), disable.clone()] {
        assert_eq!(post_policy(&h, &tok, &admin_id, body).await, StatusCode::CONFLICT);
    }
    // A disabled admin does not count.
    let carol = make_user(&h, &tok, "carol").await;
    let disabled_admin = json!({ "IsAdministrator": true, "IsDisabled": true });
    assert_eq!(post_policy(&h, &tok, &carol, disabled_admin).await, StatusCode::NO_CONTENT);
    assert_eq!(post_policy(&h, &tok, &admin_id, demote.clone()).await, StatusCode::CONFLICT);
    let policy = get_policy(&h, &tok, &admin_id).await;
    assert_eq!(policy["IsAdministrator"], json!(true));
    assert_eq!(policy["IsDisabled"], json!(false));

    // With a second enabled admin the first may step down; the second is then the last one.
    let bob = make_user(&h, &tok, "bob").await;
    let promote = json!({ "IsAdministrator": true });
    assert_eq!(post_policy(&h, &tok, &bob, promote).await, StatusCode::NO_CONTENT);
    assert_eq!(post_policy(&h, &tok, &admin_id, demote).await, StatusCode::NO_CONTENT);
    let login = json!({ "Username": "bob", "Pw": "good-pw" });
    let (st, auth) = h
        .json_req(Method::POST, "/Users/AuthenticateByName", None, Some(login))
        .await;
    assert_eq!(st, StatusCode::OK);
    let bob_tok = auth["AccessToken"].as_str().unwrap().to_string();
    assert_eq!(post_policy(&h, &bob_tok, &bob, disable).await, StatusCode::CONFLICT);
    assert_eq!(get_policy(&h, &bob_tok, &bob).await["IsDisabled"], json!(false));
}

#[tokio::test]
async fn deleting_the_last_enabled_admin_is_refused() {
    let h = TestHarness::new("access_delete_last_admin").await;
    let (tok, admin_id) = h.complete_setup_and_login().await;
    let delete = |uid: String| {
        let h = &h;
        let tok = tok.clone();
        async move {
            h.json_req(Method::DELETE, &format!("/Users/{uid}"), Some(&tok), None)
                .await
                .0
        }
    };
    // A disabled admin does not count.
    let carol = make_user(&h, &tok, "carol").await;
    let disabled_admin = json!({ "IsAdministrator": true, "IsDisabled": true });
    assert_eq!(post_policy(&h, &tok, &carol, disabled_admin).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(admin_id.clone()).await, StatusCode::CONFLICT);
    let (st, user) = h
        .json_req(Method::GET, &format!("/Users/{admin_id}"), Some(&tok), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(user["Policy"]["IsAdministrator"], json!(true));

    // One of two enabled admins may be deleted.
    let bob = make_user(&h, &tok, "bob").await;
    let promote = json!({ "IsAdministrator": true });
    assert_eq!(post_policy(&h, &tok, &bob, promote).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(bob.clone()).await, StatusCode::NO_CONTENT);
    let (st, _) = h
        .json_req(Method::GET, &format!("/Users/{bob}"), Some(&tok), None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(delete(bob).await, StatusCode::NOT_FOUND);
    // A disabled admin is not the last enabled one and can be deleted.
    assert_eq!(delete(carol).await, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn policy_rejects_unknown_library() {
    let h = TestHarness::new("access_unknown_lib").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let uid = make_user(&h, &tok, "bob").await;
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&tok),
            Some(json!({
                "EnableAllFolders": false,
                "EnabledFolders": ["00000000000000000000000000000000"]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn deleting_library_removes_it_from_user_policies() {
    let h = TestHarness::new("access_delete_lib").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let a = h
        .state
        .db
        .create_library("Alpha", "movies", &["/media/alpha".to_string()])
        .await
        .unwrap();
    let b = h
        .state
        .db
        .create_library("Beta", "movies", &["/media/beta".to_string()])
        .await
        .unwrap();
    let uid = make_user(&h, &tok, "carol").await;
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&tok),
            Some(json!({ "EnableAllFolders": false, "EnabledFolders": [a.id, b.id] })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _) = h
        .json_req(Method::DELETE, "/Library/VirtualFolders?name=Alpha", Some(&tok), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let policy = get_policy(&h, &tok, &uid).await;
    assert_eq!(policy["EnabledFolders"], json!([b.id]));
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&tok),
            Some(json!({
                "EnableAllFolders": policy["EnableAllFolders"],
                "EnabledFolders": policy["EnabledFolders"],
                "MaxParentalRating": policy["MaxParentalRating"],
            })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

// ---- Enforcement of library access and parental ratings ----

const MOVIE: &str = "accmovier";
const CARTOON: &str = "acccartoong";
const SERIES: &str = "accseriesma";
const SEASON: &str = "accseasonma";
const EPISODE: &str = "accepisodema";
const HOME: &str = "acchomevideo";

struct Fixture {
    admin_tok: String,
    admin_id: String,
    movies: String,
    kids: String,
    /// The R movie's file, sidecars and poster, outside the server's data dir.
    _media: ScratchDir,
}

fn rated(mut row: jf_db::ItemRow, rating: &str) -> jf_db::ItemRow {
    row.official_rating = Some(rating.to_string());
    row
}

/// Two libraries: "Movies" (R movie, TV-MA series with an unrated season and
/// episode, unrated home video) and "Kids" (G cartoon). The R movie has a
/// file, an external subtitle, lyrics and a poster, so an admin can fetch them.
async fn setup_fixture(h: &TestHarness) -> Fixture {
    let (admin_tok, admin_id) = h.complete_setup_and_login().await;
    let db = &h.state.db;
    let movies = db
        .create_library("Movies", "movies", &["/media/movies".to_string()])
        .await
        .unwrap();
    let kids = db
        .create_library("Kids", "movies", &["/media/kids".to_string()])
        .await
        .unwrap();

    let media_dir = ScratchDir::new("access_media");
    let media = media_dir.path();
    let movie_file = media.join("movie.mkv");
    std::fs::write(&movie_file, b"not-really-a-video").unwrap();
    std::fs::write(
        media.join("movie.en.srt"),
        "1\n00:00:00,100 --> 00:00:02,000\nSecret line\n",
    )
    .unwrap();
    std::fs::write(media.join("movie.lrc"), "[00:01.00]Secret lyric\n").unwrap();
    let poster = media.join("poster.jpg");
    std::fs::write(&poster, b"fake-jpeg").unwrap();

    let mut movie = rated(mk_item_row(MOVIE, &movies.id, "Movie", "Rated R Movie"), "R");
    movie.path = Some(movie_file.to_string_lossy().to_string());
    movie.genres_json = r#"["Horror"]"#.into();
    movie.date_created = "2026-01-05T00:00:00Z".into();
    db.upsert_item(&movie).await.unwrap();
    db.upsert_item_image(MOVIE, "Primary", &poster.to_string_lossy())
        .await
        .unwrap();

    let mut cartoon = rated(mk_item_row(CARTOON, &kids.id, "Movie", "G Cartoon"), "G");
    cartoon.genres_json = r#"["Animation"]"#.into();
    cartoon.date_created = "2026-01-04T00:00:00Z".into();
    db.upsert_item(&cartoon).await.unwrap();

    let series = rated(mk_item_row(SERIES, &movies.id, "Series", "Mature Show"), "TV-MA");
    db.upsert_item(&series).await.unwrap();
    let mut season = mk_item_row(SEASON, &movies.id, "Season", "Season 1");
    season.parent_id = Some(SERIES.into());
    season.series_id = Some(SERIES.into());
    season.index_number = Some(1);
    db.upsert_item(&season).await.unwrap();
    let mut episode = mk_item_row(EPISODE, &movies.id, "Episode", "Pilot");
    episode.parent_id = Some(SEASON.into());
    episode.series_id = Some(SERIES.into());
    episode.season_id = Some(SEASON.into());
    episode.index_number = Some(1);
    episode.parent_index_number = Some(1);
    episode.date_created = "2026-01-03T00:00:00Z".into();
    db.upsert_item(&episode).await.unwrap();

    let mut home = mk_item_row(HOME, &movies.id, "Movie", "Home Video");
    home.date_created = "2026-01-02T00:00:00Z".into();
    db.upsert_item(&home).await.unwrap();

    Fixture {
        admin_tok,
        admin_id,
        movies: movies.id,
        kids: kids.id,
        _media: media_dir,
    }
}

/// Creates the non-admin user "kid" with the given policy fields and returns (id, token).
async fn restricted_user(h: &TestHarness, fx: &Fixture, policy: Value) -> (String, String) {
    let uid = make_user(h, &fx.admin_tok, "kid").await;
    let mut body = json!({ "IsAdministrator": false, "IsDisabled": false });
    body.as_object_mut()
        .unwrap()
        .extend(policy.as_object().unwrap().clone());
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&fx.admin_tok),
            Some(body),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, auth) = h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": "kid", "Pw": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    (uid, auth["AccessToken"].as_str().unwrap().to_string())
}

/// Restricted user policy used by most tests: `EnabledFolders: [Kids]`, max 10.
async fn kids_only_user(h: &TestHarness, fx: &Fixture) -> (String, String) {
    restricted_user(
        h,
        fx,
        json!({ "EnableAllFolders": false, "EnabledFolders": [fx.kids], "MaxParentalRating": 10 }),
    )
    .await
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap_or_else(|| panic!("expected an array: {list}"))
        .iter()
        .map(|i| i["Id"].as_str().unwrap().to_string())
        .collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

async fn get_json(h: &TestHarness, tok: &str, uri: &str) -> Value {
    let (st, body) = h.json_req(Method::GET, uri, Some(tok), None).await;
    assert_eq!(st, StatusCode::OK, "GET {uri}: {body}");
    body
}

async fn get_status(h: &TestHarness, tok: &str, uri: &str) -> StatusCode {
    let req = Request::builder()
        .uri(uri)
        .header("X-Emby-Token", tok)
        .body(Body::empty())
        .unwrap();
    h.send(req).await.0
}

#[tokio::test]
async fn items_query_hides_other_libraries() {
    let h = TestHarness::new("access_items_query").await;
    let fx = setup_fixture(&h).await;
    let (uid, tok) = kids_only_user(&h, &fx).await;

    for uri in [
        "/Items?Recursive=true".to_string(),
        format!("/Users/{uid}/Items?Recursive=true"),
    ] {
        let res = get_json(&h, &tok, &uri).await;
        assert_eq!(ids(&res["Items"]), vec![CARTOON], "{uri}");
        assert_eq!(res["TotalRecordCount"], json!(1), "{uri}");
    }

    let uri = format!("/Items?ParentId={}&Recursive=true", fx.movies);
    let res = get_json(&h, &tok, &uri).await;
    assert_eq!(res["TotalRecordCount"], json!(0));

    let res = get_json(&h, &tok, "/Search/Hints?SearchTerm=o").await;
    let hits: Vec<&str> = res["SearchHints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Id"].as_str().unwrap())
        .collect();
    assert_eq!(hits, vec![CARTOON]);
    assert_eq!(res["TotalRecordCount"], json!(1));

    // The other movies are the same type as the cartoon but not accessible.
    let res = get_json(&h, &tok, &format!("/Items/{CARTOON}/Similar")).await;
    assert!(ids(&res["Items"]).is_empty(), "{res}");

    // A playlist keeps only the entries the user may see.
    let (st, pl) = h
        .json_req(
            Method::POST,
            "/Playlists",
            Some(&tok),
            Some(json!({ "Name": "Mine", "Ids": [MOVIE, CARTOON, EPISODE] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let uri = format!("/Playlists/{}/Items", pl["Id"].as_str().unwrap());
    let res = get_json(&h, &tok, &uri).await;
    assert_eq!(ids(&res["Items"]), vec![CARTOON]);
    assert_eq!(res["TotalRecordCount"], json!(1));

    // Facets and counts only reflect accessible items.
    let res = get_json(&h, &tok, "/Genres").await;
    assert_eq!(res["Items"], json!([{ "Name": "Animation", "Type": "Genre" }]));
    let res = get_json(&h, &tok, "/Items/Filters").await;
    assert_eq!(res["Genres"], json!(["Animation"]));
    let res = get_json(&h, &tok, "/Items/Counts").await;
    assert_eq!(res["MovieCount"], json!(1));
    assert_eq!(res["SeriesCount"], json!(0));
}

#[tokio::test]
async fn item_lookup_404_outside_access() {
    let h = TestHarness::new("access_item_lookup").await;
    let fx = setup_fixture(&h).await;
    let (uid, tok) = kids_only_user(&h, &fx).await;

    // Each of these serves the R movie (or the Movies library) to an admin.
    let paths = |user: &str| {
        vec![
            format!("/Users/{user}/Items/{MOVIE}"),
            format!("/Items/{MOVIE}"),
            format!("/Items/{}", fx.movies),
            format!("/Items/{MOVIE}/PlaybackInfo"),
            format!("/Videos/{MOVIE}/stream"),
            format!("/Videos/{MOVIE}/stream.mkv"),
            format!("/Audio/{MOVIE}/stream"),
            format!("/Videos/{MOVIE}/master.m3u8"),
            format!("/Items/{MOVIE}/Images/Primary"),
            format!("/Items/{MOVIE}/Images/Primary/0"),
            format!("/Videos/{MOVIE}/{MOVIE}/Subtitles/0/Stream.vtt"),
            format!("/Audio/{MOVIE}/Lyrics"),
        ]
    };
    for uri in paths(&fx.admin_id) {
        assert_eq!(get_status(&h, &fx.admin_tok, &uri).await, StatusCode::OK, "admin GET {uri}");
    }
    let mut not_found = paths(&uid);
    not_found.extend([
        format!("/Videos/{MOVIE}/transcode.mp4"),
        format!("/Videos/{MOVIE}/hls/0123456789abcdef0123456789abcdef/main.m3u8"),
        format!("/Items/{MOVIE}/Cast/0/Image"),
    ]);
    for uri in not_found {
        assert_eq!(get_status(&h, &tok, &uri).await, StatusCode::NOT_FOUND, "restricted GET {uri}");
    }

    // User data writes for an inaccessible item are refused the same way.
    for uri in [
        format!("/UserFavoriteItems/{MOVIE}"),
        format!("/Users/{uid}/PlayedItems/{MOVIE}"),
    ] {
        let (st, _) = h.json_req(Method::POST, &uri, Some(&tok), None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "restricted POST {uri}");
    }
    let ud = h.state.db.get_user_item_data(&uid, MOVIE).await.unwrap();
    assert!(!ud.is_favorite && !ud.played && ud.playback_position_ticks == 0);

    // The accessible item still works.
    let uri = format!("/Users/{uid}/Items/{CARTOON}");
    assert_eq!(get_status(&h, &tok, &uri).await, StatusCode::OK);
    let (st, _) = h
        .json_req(Method::POST, &format!("/UserFavoriteItems/{CARTOON}"), Some(&tok), None)
        .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn session_reporting_ignores_inaccessible_items() {
    let h = TestHarness::new("access_session_reports").await;
    let fx = setup_fixture(&h).await;
    let (uid, tok) = kids_only_user(&h, &fx).await;
    let now_playing = || async {
        let sessions = h.state.db.list_sessions().await.unwrap();
        let session = sessions.into_iter().find(|s| s.user_id == uid).unwrap();
        session.now_playing_item_id
    };

    // Reports for a hidden item get the usual 204, and nothing is recorded.
    for (uri, ticks) in [
        ("/Sessions/Playing", 5_000_000),
        ("/Sessions/Playing/Progress", 10_000_000),
        ("/Sessions/Playing/Stopped", 20_000_000),
    ] {
        let body = json!({ "ItemId": MOVIE, "PositionTicks": ticks });
        let (st, _) = h.json_req(Method::POST, uri, Some(&tok), Some(body)).await;
        assert_eq!(st, StatusCode::NO_CONTENT, "{uri}");
        assert_eq!(now_playing().await, None, "{uri}");
    }
    let ud = h.state.db.get_user_item_data(&uid, MOVIE).await.unwrap();
    assert!(!ud.played && ud.playback_position_ticks == 0 && ud.last_played_date.is_none());
    let res = get_json(&h, &tok, "/UserItems/Resume").await;
    assert!(ids(&res["Items"]).is_empty());

    // An id that is not a library item (e.g. a Live TV channel) is still recorded
    // as now playing, as before.
    for uri in ["/Sessions/Playing", "/Sessions/Playing/Progress"] {
        let body = json!({ "ItemId": "livechannel1", "PositionTicks": 10_000_000 });
        let (st, _) = h.json_req(Method::POST, uri, Some(&tok), Some(body)).await;
        assert_eq!(st, StatusCode::NO_CONTENT, "{uri}");
        assert_eq!(now_playing().await.as_deref(), Some("livechannel1"), "{uri}");
    }

    // Accessible items are recorded normally.
    let body = json!({ "ItemId": CARTOON, "PositionTicks": 10_000_000 });
    let (st, _) = h
        .json_req(Method::POST, "/Sessions/Playing/Progress", Some(&tok), Some(body))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(now_playing().await.as_deref(), Some(CARTOON));
    let ud = h.state.db.get_user_item_data(&uid, CARTOON).await.unwrap();
    assert_eq!(ud.playback_position_ticks, 10_000_000);
}

#[tokio::test]
async fn media_segments_empty_for_inaccessible() {
    let h = TestHarness::new("access_media_segments").await;
    let fx = setup_fixture(&h).await;
    let (_, tok) = kids_only_user(&h, &fx).await;
    let intro = jf_db::MediaSegmentDto {
        id: String::new(),
        item_id: MOVIE.into(),
        segment_type: "Intro".into(),
        start_ticks: 0,
        end_ticks: 300_000_000,
    };
    h.state.db.replace_provider_segments(MOVIE, "api", &[intro]).await.unwrap();

    let res = get_json(&h, &fx.admin_tok, &format!("/MediaSegments/{MOVIE}")).await;
    assert_eq!(res["TotalRecordCount"], json!(1));

    for uri in [
        format!("/MediaSegments/{MOVIE}"),
        "/MediaSegments/00000000000000000000000000000000".to_string(),
    ] {
        let res = get_json(&h, &tok, &uri).await;
        assert_eq!(res["Items"], json!([]), "{uri}");
        assert_eq!(res["TotalRecordCount"], json!(0), "{uri}");
    }
}

#[tokio::test]
async fn views_hide_other_libraries() {
    let h = TestHarness::new("access_views").await;
    let fx = setup_fixture(&h).await;
    let (uid, tok) = kids_only_user(&h, &fx).await;

    for uri in [
        "/UserViews".to_string(),
        format!("/Users/{uid}/Views"),
        "/Library/MediaFolders".to_string(),
    ] {
        let res = get_json(&h, &tok, &uri).await;
        assert_eq!(ids(&res["Items"]), vec![fx.kids.clone()], "{uri}");
        assert_eq!(res["TotalRecordCount"], json!(1), "{uri}");
    }
}

#[tokio::test]
async fn latest_and_resume_filtered() {
    let h = TestHarness::new("access_latest_resume").await;
    let fx = setup_fixture(&h).await;
    let (uid, tok) = kids_only_user(&h, &fx).await;

    for uri in ["/Items/Latest".to_string(), format!("/Users/{uid}/Items/Latest")] {
        let res = get_json(&h, &tok, &uri).await;
        assert_eq!(ids(&res), vec![CARTOON], "{uri}");
    }
    let uri = format!("/Users/{uid}/Items/Latest?ParentId={}", fx.movies);
    assert!(ids(&get_json(&h, &tok, &uri).await).is_empty());

    // Progress recorded before access was restricted must not resurface.
    for id in [MOVIE, CARTOON] {
        h.state
            .db
            .update_playback_position(&uid, id, 5_000_000, Some(100_000_000))
            .await
            .unwrap();
    }
    for uri in ["/UserItems/Resume".to_string(), format!("/Users/{uid}/Items/Resume")] {
        let res = get_json(&h, &tok, &uri).await;
        assert_eq!(ids(&res["Items"]), vec![CARTOON], "{uri}");
        assert_eq!(res["TotalRecordCount"], json!(1), "{uri}");
    }
}

#[tokio::test]
async fn episode_inherits_series_rating() {
    let h = TestHarness::new("access_series_rating").await;
    let fx = setup_fixture(&h).await;
    let (uid, tok) = restricted_user(
        &h,
        &fx,
        json!({ "EnableAllFolders": true, "MaxParentalRating": 13 }),
    )
    .await;

    let res = get_json(&h, &tok, "/Items?Recursive=true").await;
    assert_eq!(
        sorted(ids(&res["Items"])),
        sorted(vec![CARTOON.to_string(), HOME.to_string()])
    );
    assert_eq!(res["TotalRecordCount"], json!(2));

    for uri in [
        format!("/Shows/{SERIES}/Seasons"),
        format!("/Shows/{SERIES}/Episodes"),
        "/Shows/NextUp".to_string(),
    ] {
        let res = get_json(&h, &tok, &uri).await;
        assert!(ids(&res["Items"]).is_empty(), "{uri}: {res}");
    }
    for id in [SERIES, SEASON, EPISODE, MOVIE] {
        let uri = format!("/Users/{uid}/Items/{id}");
        assert_eq!(get_status(&h, &tok, &uri).await, StatusCode::NOT_FOUND, "{uri}");
    }
    let uri = format!("/Users/{uid}/Items/{HOME}");
    assert_eq!(get_status(&h, &tok, &uri).await, StatusCode::OK);
}

#[tokio::test]
async fn admin_sees_everything() {
    let h = TestHarness::new("access_admin").await;
    let fx = setup_fixture(&h).await;
    // Restrictive policy fields are ignored for administrators.
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{}/Policy", fx.admin_id),
            Some(&fx.admin_tok),
            Some(json!({
                "IsAdministrator": true,
                "IsDisabled": false,
                "EnableAllFolders": false,
                "EnabledFolders": [fx.kids],
                "MaxParentalRating": 0
            })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let res = get_json(&h, &fx.admin_tok, "/Items?Recursive=true").await;
    assert_eq!(res["TotalRecordCount"], json!(6));
    let res = get_json(&h, &fx.admin_tok, "/UserViews").await;
    assert_eq!(
        sorted(ids(&res["Items"])),
        sorted(vec![fx.movies.clone(), fx.kids.clone()])
    );
    let res = get_json(&h, &fx.admin_tok, &format!("/Shows/{SERIES}/Episodes")).await;
    assert_eq!(ids(&res["Items"]), vec![EPISODE]);
    for id in [MOVIE, EPISODE] {
        get_json(&h, &fx.admin_tok, &format!("/Users/{}/Items/{id}", fx.admin_id)).await;
    }
}

#[tokio::test]
async fn path_hidden_from_non_admin() {
    let h = TestHarness::new("access_path_hidden").await;
    let fx = setup_fixture(&h).await;
    let (uid, tok) = restricted_user(&h, &fx, json!({})).await;

    // Item DTO and its embedded media sources.
    let item = get_json(&h, &tok, &format!("/Users/{uid}/Items/{MOVIE}")).await;
    assert!(item.get("Path").is_none(), "Path leaked: {item}");
    assert!(!item["MediaSources"].as_array().unwrap().is_empty());
    assert!(item["MediaSources"][0].get("Path").is_none());
    let list = get_json(&h, &tok, "/Items?Recursive=true&IncludeItemTypes=Movie").await;
    for it in list["Items"].as_array().unwrap() {
        assert!(it.get("Path").is_none(), "Path leaked in list: {it}");
        for ms in it["MediaSources"].as_array().into_iter().flatten() {
            assert!(ms.get("Path").is_none());
        }
    }
    // Library views do not expose the library location either.
    let views = get_json(&h, &tok, "/UserViews").await;
    for v in views["Items"].as_array().unwrap() {
        assert!(v.get("Path").is_none(), "library path leaked: {v}");
    }

    // PlaybackInfo media sources.
    let (st, info) = h
        .json_req(Method::POST, &format!("/Items/{MOVIE}/PlaybackInfo"), Some(&tok), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{info}");
    let ms = &info["MediaSources"][0];
    assert!(ms.is_object());
    assert!(ms.get("Path").is_none(), "Path leaked: {ms}");

    // Admin still gets paths.
    let item = get_json(&h, &fx.admin_tok, &format!("/Users/{}/Items/{MOVIE}", fx.admin_id)).await;
    assert!(item["Path"].as_str().unwrap().ends_with("movie.mkv"));
    assert!(item["MediaSources"][0]["Path"].as_str().unwrap().ends_with("movie.mkv"));
    let (_, info) = h
        .json_req(
            Method::POST,
            &format!("/Items/{MOVIE}/PlaybackInfo"),
            Some(&fx.admin_tok),
            None,
        )
        .await;
    assert!(info["MediaSources"][0]["Path"].as_str().unwrap().ends_with("movie.mkv"));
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

async fn add_channel(h: &TestHarness, id: &str, url: &str) {
    let tuner = h
        .state
        .db
        .create_tuner_host("m3u", "http://example.invalid/p.m3u", None)
        .await
        .unwrap();
    let ch = jf_db::LiveTvChannelRow {
        id: id.to_string(),
        tuner_host_id: tuner.id.clone(),
        name: "Chan".into(),
        channel_number: Some("1".into()),
        stream_url: url.to_string(),
        logo_url: None,
        group_title: None,
        tvg_id: None,
    };
    h.state.db.replace_channels_for_tuner(&tuner.id, &[ch]).await.unwrap();
}

async fn raw_get(h: &TestHarness, tok: &str, uri: &str) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    let req = Request::builder()
        .uri(uri)
        .header("X-Emby-Token", tok)
        .body(Body::empty())
        .unwrap();
    h.send(req).await
}

#[tokio::test]
async fn livetv_stream_url_hidden_and_proxied() {
    let h = TestHarness::new("access_livetv_proxy").await;
    let fx = setup_fixture(&h).await;
    let (_uid, tok) = restricted_user(&h, &fx, json!({})).await;
    let addr = spawn_ts_server().await;
    let real = format!("http://{addr}/live.ts");
    add_channel(&h, "chan0000001", &real).await;

    let list = get_json(&h, &tok, "/LiveTv/Channels").await;
    assert_eq!(list["Items"][0]["StreamUrl"], json!("/LiveTv/Channels/chan0000001/stream"));
    let one = get_json(&h, &tok, "/LiveTv/Channels/chan0000001").await;
    assert_eq!(one["StreamUrl"], json!("/LiveTv/Channels/chan0000001/stream"));

    let (st, headers, body) = raw_get(&h, &tok, "/LiveTv/Channels/chan0000001/stream").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, b"TSDATA");
    assert_eq!(headers["content-type"], "video/mp2t");
    assert_eq!(headers["cache-control"], "no-store");

    let list = get_json(&h, &fx.admin_tok, "/LiveTv/Channels").await;
    assert_eq!(list["Items"][0]["StreamUrl"], json!(real));
    let one = get_json(&h, &fx.admin_tok, "/LiveTv/Channels/chan0000001").await;
    assert_eq!(one["StreamUrl"], json!(real));
}

#[tokio::test]
async fn livetv_proxy_rejects_link_local() {
    let h = TestHarness::new("access_livetv_linklocal").await;
    let fx = setup_fixture(&h).await;
    add_channel(&h, "chan0000002", "http://169.254.169.254/latest/").await;
    let st = get_status(&h, &fx.admin_tok, "/LiveTv/Channels/chan0000002/stream").await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn livetv_proxy_rejects_non_http() {
    let h = TestHarness::new("access_livetv_nonhttp").await;
    let fx = setup_fixture(&h).await;
    add_channel(&h, "chan0000003", "file:///etc/passwd").await;
    let st = get_status(&h, &fx.admin_tok, "/LiveTv/Channels/chan0000003/stream").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn livetv_proxy_resolves_hostname() {
    let h = TestHarness::new("access_livetv_hostname").await;
    let fx = setup_fixture(&h).await;
    let (_uid, tok) = restricted_user(&h, &fx, json!({})).await;
    let addr = spawn_ts_server().await;
    add_channel(&h, "chan0000004", &format!("http://localhost:{}/live.ts", addr.port())).await;
    let (st, _, body) = raw_get(&h, &tok, "/LiveTv/Channels/chan0000004/stream").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, b"TSDATA");
}

/// Collects every log event (message and fields) emitted on this thread while installed.
#[derive(Clone, Default)]
struct LogCapture(std::sync::Arc<std::sync::Mutex<String>>);

impl LogCapture {
    fn text(&self) -> String {
        self.0.lock().unwrap().clone()
    }
}

struct FieldWriter<'a>(&'a mut String);

impl tracing::field::Visit for FieldWriter<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={:?} ", field.name(), value));
    }
}

impl tracing::Subscriber for LogCapture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        span.record(&mut FieldWriter(&mut self.0.lock().unwrap()));
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        values.record(&mut FieldWriter(&mut self.0.lock().unwrap()));
    }
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut log = self.0.lock().unwrap();
        event.record(&mut FieldWriter(&mut log));
        log.push('\n');
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn livetv_proxy_logs_never_contain_the_upstream_url() {
    let capture = LogCapture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let h = TestHarness::new("access_livetv_log_url").await;
    let fx = setup_fixture(&h).await;

    // Unreachable upstream: reqwest's error names the URL, with any token in its query.
    add_channel(&h, "chan0000006", "http://user:s3cret@127.0.0.1:1/live.ts?token=t0ken").await;
    let st = get_status(&h, &fx.admin_tok, "/LiveTv/Channels/chan0000006/stream").await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);

    let log = capture.text();
    assert!(log.contains("live tv upstream request failed"), "{log}");
    assert!(!log.contains("s3cret") && !log.contains("t0ken"), "{log}");
}

#[tokio::test]
async fn livetv_recording_paths_hidden_from_non_admin() {
    let h = TestHarness::new("access_livetv_rec_paths").await;
    let fx = setup_fixture(&h).await;
    let (_uid, tok) = restricted_user(&h, &fx, json!({})).await;
    add_channel(&h, "chan0000005", "http://127.0.0.1:1/x").await;
    let pool = h.state.db.pool();
    sqlx::query(
        "INSERT INTO live_tv_recordings (id, channel_id, name, path, start_date, end_date, status)
         VALUES ('rec1', 'chan0000005', 'Show', '/srv/rec/show.ts', '2026-01-01T00:00:00Z', NULL, 'Done')",
    )
    .execute(pool)
    .await
    .unwrap();
    let timer = h
        .state
        .db
        .create_live_tv_timer("chan0000005", None, "T", "2026-01-01T00:00:00Z", "2026-01-01T01:00:00Z")
        .await
        .unwrap();
    sqlx::query("UPDATE live_tv_timers SET recording_path = '/srv/rec/t.ts' WHERE id = ?")
        .bind(&timer.id)
        .execute(pool)
        .await
        .unwrap();

    let rec = get_json(&h, &tok, "/LiveTv/Recordings").await;
    assert_eq!(rec["Items"][0]["Path"], json!(""));
    let tim = get_json(&h, &tok, "/LiveTv/Timers").await;
    assert!(tim["Items"][0]["RecordingPath"].is_null());

    let rec = get_json(&h, &fx.admin_tok, "/LiveTv/Recordings").await;
    assert_eq!(rec["Items"][0]["Path"], json!("/srv/rec/show.ts"));
    let tim = get_json(&h, &fx.admin_tok, "/LiveTv/Timers").await;
    assert_eq!(tim["Items"][0]["RecordingPath"], json!("/srv/rec/t.ts"));
}
