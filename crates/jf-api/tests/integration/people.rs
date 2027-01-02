//! People: stored in `persons` and `item_people`, served as person items.
//! Libraries disable TheMovieDb and TVMaze, so nothing reaches the network.

use crate::common::test_plugin::{item_of, login_as_viewer, refresh, tv_library, OFFLINE};
use crate::common::TestHarness;
use http::{Method, StatusCode};
use jf_db::{ItemQuery, ItemRow, LibraryRow};
use serde_json::{json, Value};

/// A movie library holding one movie, `title`, with `people_json`, scanned.
async fn movie_library(h: &TestHarness, name: &str, title: &str, people: Value) -> (LibraryRow, ItemRow) {
    let dir = h.tmp_dir.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{title} (2001).mkv")), b"not really a video").unwrap();
    let lib = h.state.db.create_library(name, "movies", &[dir.to_string_lossy().to_string()]).await.unwrap();
    let options = json!({ "DisabledMetadataFetchers": OFFLINE, "DisabledImageFetchers": OFFLINE });
    h.state.db.set_library_options(&lib.id, &options.to_string()).await.unwrap();
    jf_library::scan_library(&h.state.db, &lib, &h.state.media_dir, jf_library::ScanKind::Manual).await.unwrap();
    let (rows, _) = h
        .state
        .db
        .query_items(&ItemQuery { library_id: Some(lib.id.clone()), include_item_types: vec!["Movie".into()], ..Default::default() })
        .await
        .unwrap();
    let mut movie = rows.into_iter().next().expect("the movie");
    movie.people_json = people.to_string();
    h.state.db.upsert_item(&movie).await.unwrap();
    (lib, movie)
}

fn names(v: &Value) -> Vec<String> {
    v["Items"].as_array().unwrap().iter().map(|p| p["Name"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn people_json_migrates_once() {
    let h = TestHarness::new("people_migrate").await;
    h.complete_setup_and_login().await;
    let structured = json!([
        { "Name": "Ada Example", "Role": "Captain", "Type": "Actor", "ImageUrl": null },
        { "Name": "Cleo Director", "Role": null, "Type": "Director" }
    ]);
    let (_, a) = movie_library(&h, "A", "Film A", structured).await;
    let (_, b) = movie_library(&h, "B", "Film B", json!(["Ada Example", "Bea Plain"])).await;
    // Scans link people already; start from an unmigrated database.
    sqlx::query("DELETE FROM item_people").execute(h.state.db.pool()).await.unwrap();

    assert_eq!(h.state.db.migrate_people_json().await.unwrap(), 2);
    assert_eq!(h.state.db.migrate_people_json().await.unwrap(), 0, "idempotent");

    let links = h.state.db.item_people(&a.id).await.unwrap();
    let got: Vec<(&str, &str, Option<&str>, i64)> =
        links.iter().map(|(l, p)| (p.name.as_str(), l.kind.as_str(), l.role.as_deref(), l.sort_order)).collect();
    assert_eq!(got, [("Ada Example", "Actor", Some("Captain"), 0), ("Cleo Director", "Director", None, 1)]);
    let links_b = h.state.db.item_people(&b.id).await.unwrap();
    assert_eq!(links_b[0].1.id, links[0].1.id, "one person per name");
    assert_eq!(links_b[1].0.kind, "Actor");
}

#[tokio::test]
async fn refresh_links_people_with_kinds() {
    let h = TestHarness::new("people_refresh").await;
    let (token, _) = h.complete_setup_and_login().await;
    let people = json!([
        { "name": "Ada Example", "role": "Captain Test", "type": "Actor", "providerIds": { "Test": "p1" } },
        { "name": "Cleo Director", "type": "Director" }
    ]);
    tv_library(&h, json!({ "people": people }), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    refresh(&h, &token, &series.id).await;

    let links = h.state.db.item_people(&series.id).await.unwrap();
    let got: Vec<(&str, &str, Option<&str>)> = links.iter().map(|(l, p)| (p.name.as_str(), l.kind.as_str(), l.role.as_deref())).collect();
    assert_eq!(got, [("Ada Example", "Actor", Some("Captain Test")), ("Cleo Director", "Director", None)]);
    assert_eq!(links[0].1.provider_ids().get("Test").map(String::as_str), Some("p1"));

    let (_, dto) = h.json_req(Method::GET, &format!("/Items/{}", series.id), Some(&token), None).await;
    assert_eq!(dto["People"][0]["Name"], "Ada Example");
    assert_eq!(dto["People"][0]["Id"], links[0].1.id.as_str());
    assert_eq!(dto["People"][0]["Type"], "Actor");
    assert_eq!(dto["People"][0]["Role"], "Captain Test");
    assert_eq!(dto["People"][1]["Type"], "Director");
    h.state.plugins.shutdown_all().await;
}

#[tokio::test]
async fn persons_endpoint_lists_people() {
    let h = TestHarness::new("people_list").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie_library(&h, "A", "Film A", json!(["Ada Example", "Bea Plain"])).await;
    h.state.db.migrate_people_json().await.unwrap();
    let (st, all) = h.json_req(Method::GET, "/Persons", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(names(&all), ["Ada Example", "Bea Plain"]);
    assert_eq!(all["TotalRecordCount"], 2);
    assert_eq!(all["Items"][0]["Type"], "Person");
    assert!(all["Items"][0]["Id"].as_str().is_some_and(|id| !id.is_empty()));
    let (_, found) = h.json_req(Method::GET, "/Persons?SearchTerm=bea", Some(&token), None).await;
    assert_eq!(names(&found), ["Bea Plain"]);
    let (_, page) = h.json_req(Method::GET, "/Persons?StartIndex=1&Limit=1", Some(&token), None).await;
    assert_eq!((names(&page), page["TotalRecordCount"].as_i64()), (vec!["Bea Plain".to_owned()], Some(2)));
}

#[tokio::test]
async fn person_by_name_returns_person_dto() {
    let h = TestHarness::new("people_by_name").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie_library(&h, "A", "Film A", json!(["Ada Example"])).await;
    h.state.db.migrate_people_json().await.unwrap();
    let mut person = h.state.db.get_person_by_name("ada example").await.unwrap().expect("found ignoring case");
    person.overview = Some("An actor invented for tests.".into());
    person.birth_date = Some("1970-03-04".into());
    person.death_date = Some("2040-01-02".into());
    person.production_locations_json = json!(["Exampleville, Testland"]).to_string();
    person.provider_ids_json = json!({ "Imdb": "nm0000001", "Tvdb": "3001" }).to_string();
    h.state.db.update_person_metadata(&person).await.unwrap();

    let (st, dto) = h.json_req(Method::GET, "/Persons/Ada%20Example", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dto["Type"], "Person");
    assert_eq!(dto["Id"], person.id.as_str());
    assert_eq!(dto["Name"], "Ada Example");
    assert_eq!(dto["Overview"], "An actor invented for tests.");
    assert_eq!(dto["PremiereDate"], "1970-03-04");
    assert_eq!(dto["EndDate"], "2040-01-02");
    assert_eq!(dto["ProductionLocations"], json!(["Exampleville, Testland"]));
    assert_eq!(dto["ProviderIds"]["Imdb"], "nm0000001");
    assert_eq!(dto["ExternalUrls"][0], json!({ "Name": "IMDb", "Url": "https://www.imdb.com/name/nm0000001" }));
    let (st, by_id) = h.json_req(Method::GET, &format!("/Items/{}", person.id), Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(by_id["Name"], "Ada Example");
    assert_eq!(by_id["Type"], "Person");
    let (st, _) = h.json_req(Method::GET, "/Persons/Nobody%20Known", Some(&token), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn person_ids_filter_respects_library_access() {
    let h = TestHarness::new("people_access").await;
    let (admin, _) = h.complete_setup_and_login().await;
    let (lib_a, film_a) = movie_library(&h, "A", "Film A", json!(["Ada Example"])).await;
    let (_, film_b) = movie_library(&h, "B", "Film B", json!(["Ada Example", "Bea Hidden"])).await;
    h.state.db.migrate_people_json().await.unwrap();
    let ada = h.state.db.get_person_by_name("Ada Example").await.unwrap().unwrap();

    let viewer = login_as_viewer(&h, &admin).await;
    let (_, me) = h.json_req(Method::GET, "/Users/Me", Some(&viewer), None).await;
    let viewer_id = me["Id"].as_str().unwrap().to_owned();
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{viewer_id}/Policy"),
            Some(&admin),
            Some(json!({ "EnableAllFolders": false, "EnabledFolders": [lib_a.id] })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let uri = format!("/Items?Recursive=true&PersonIds={}", ada.id);
    let (_, as_admin) = h.json_req(Method::GET, &uri, Some(&admin), None).await;
    let mut ids: Vec<&str> = as_admin["Items"].as_array().unwrap().iter().map(|i| i["Id"].as_str().unwrap()).collect();
    ids.sort();
    let mut both = vec![film_a.id.as_str(), film_b.id.as_str()];
    both.sort();
    assert_eq!(ids, both);
    let (_, as_viewer) = h.json_req(Method::GET, &uri, Some(&viewer), None).await;
    let ids: Vec<&str> = as_viewer["Items"].as_array().unwrap().iter().map(|i| i["Id"].as_str().unwrap()).collect();
    assert_eq!(ids, [film_a.id.as_str()]);

    // A person only in the hidden library is not visible to the viewer.
    let (_, people) = h.json_req(Method::GET, "/Persons", Some(&viewer), None).await;
    assert_eq!(names(&people), ["Ada Example"]);
    let (st, _) = h.json_req(Method::GET, "/Persons/Bea%20Hidden", Some(&viewer), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let bea = h.state.db.get_person_by_name("Bea Hidden").await.unwrap().unwrap();
    let (st, _) = h.json_req(Method::GET, &format!("/Items/{}", bea.id), Some(&viewer), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn person_image_is_served() {
    let h = TestHarness::new("people_image").await;
    let (token, _) = h.complete_setup_and_login().await;
    movie_library(&h, "A", "Film A", json!(["Ada Example"])).await;
    h.state.db.migrate_people_json().await.unwrap();
    let mut ada = h.state.db.get_person_by_name("Ada Example").await.unwrap().unwrap();
    let uri = format!("/Items/{}/Images/Primary", ada.id);
    let (st, _) = h.json_req(Method::GET, &uri, Some(&token), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "no photo yet");

    // Where the server keeps people's photos; it serves images from no other part of its data dir.
    std::fs::create_dir_all(h.tmp_dir.join("people")).unwrap();
    let photo = h.tmp_dir.join("people").join("ada.png");
    // A 1x1 PNG.
    let png: [u8; 67] = [
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
        0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D,
        0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    std::fs::write(&photo, png).unwrap();
    ada.primary_image_path = Some(photo.to_string_lossy().to_string());
    h.state.db.update_person_metadata(&ada).await.unwrap();
    let req = http::Request::builder()
        .uri(&uri)
        .header("X-Emby-Token", &token)
        .body(axum::body::Body::empty())
        .unwrap();
    let (st, headers, bytes) = h.send(req).await;
    assert_eq!(st, StatusCode::OK);
    assert!(headers.get("content-type").unwrap().to_str().unwrap().starts_with("image/"));
    assert_eq!(&bytes[..], &png[..]);
    let (_, dto) = h.json_req(Method::GET, "/Persons/Ada%20Example", Some(&token), None).await;
    assert!(dto["ImageTags"]["Primary"].as_str().is_some_and(|t| !t.is_empty()));

    // The web client fetches images with an image token instead of its session token.
    let (st, body) = h.json_req(Method::POST, "/Auth/ImageToken", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    let image_token = body["StreamToken"].as_str().expect("StreamToken");
    let req = http::Request::builder()
        .uri(format!("{uri}?stream_token={image_token}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let (st, _, bytes) = h.send(req).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(&bytes[..], &png[..]);
}

#[tokio::test]
async fn first_person_view_fetches_metadata() {
    let h = TestHarness::new("people_first_view").await;
    let (token, _) = h.complete_setup_and_login().await;
    tv_library(&h, json!({ "people": [{ "name": "Ada Example", "type": "Actor" }] }), &OFFLINE).await;
    let series = item_of(&h, "Series").await;
    refresh(&h, &token, &series.id).await;
    let ada = h.state.db.get_person_by_name("Ada Example").await.unwrap().expect("linked");
    assert_eq!(ada.overview, None);

    let (st, _) = h.json_req(Method::GET, "/Persons/Ada%20Example", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let ada = loop {
        let p = h.state.db.get_person(&ada.id).await.unwrap().unwrap();
        if p.overview.is_some() {
            break p;
        }
        assert!(std::time::Instant::now() < deadline, "person not refreshed");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(ada.overview.as_deref(), Some("From the test plugin"));
    assert_eq!(ada.birth_date.as_deref(), Some("1970-03-04"));
    assert_eq!(ada.production_locations(), ["Testville"]);
    assert_eq!(ada.provider_ids().get("Test").map(String::as_str), Some("p42"));
    let (_, dto) = h.json_req(Method::GET, "/Persons/Ada%20Example", Some(&token), None).await;
    assert_eq!(dto["Overview"], "From the test plugin");

    // A refresh asks again and replaces what changed.
    let mut changed = ada.clone();
    changed.overview = Some("Edited".into());
    h.state.db.update_person_metadata(&changed).await.unwrap();
    let (st, _) = h.json_req(Method::POST, &format!("/Items/{}/Refresh?MetadataRefreshMode=FullRefresh", ada.id), Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while h.state.db.get_person(&ada.id).await.unwrap().unwrap().overview.as_deref() != Some("From the test plugin") {
        assert!(std::time::Instant::now() < deadline, "person refresh did not replace the overview");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    h.state.plugins.shutdown_all().await;
}
