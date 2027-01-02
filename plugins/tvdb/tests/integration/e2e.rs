//! The TheTVDB plugin end to end: the real `jf-server` binary, with the plugin bundled, against
//! the fake TheTVDB. Libraries disable TheMovieDb and TVMaze, so nothing reaches the network.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const PLUGIN_ID: &str = "9b5694ab0c4948cbaab5700828a1e5ce";
const PASSWORD: &str = "e2e-Password-1";

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Builds a binary of the workspace and returns its path.
fn built(package: &str, bin: &str) -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "-p", package, "--bin", bin])
        .current_dir(workspace())
        .status()
        .expect("run cargo build");
    assert!(status.success(), "building {bin} failed");
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| workspace().join("target"));
    target.join("debug").join(format!("{bin}{}", std::env::consts::EXE_SUFFIX))
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "jf-tvdb-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

/// The server process; stopped (and its folder removed) when dropped.
struct Server {
    child: Child,
    base: String,
    log: PathBuf,
    root: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = std::fs::read_to_string(&self.log).unwrap_or_default();
            let tail: Vec<&str> = log.lines().rev().take(80).collect();
            eprintln!("--- server log (last lines) ---");
            for line in tail.into_iter().rev() {
                eprintln!("{}", without_colours(line));
            }
        }
        let _ = Command::new("kill").args(["-TERM", &self.child.id().to_string()]).status();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn touch(path: PathBuf) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"not really a video").unwrap();
}

fn start_server() -> Server {
    let root = temp_dir();
    let (data, media, web, bundled) = (root.join("data"), root.join("media"), root.join("web"), root.join("bundled"));
    for d in [&data, &web] {
        std::fs::create_dir_all(d).unwrap();
    }
    let show = media.join("Shows").join("Synthetic Show (2001) [tvdbid-1001]");
    touch(show.join("Season 01").join("Synthetic Show - S01E01.mkv"));
    touch(show.join("Season 01").join("Synthetic Show - S01E03.mkv"));
    touch(show.join("Season 00").join("Synthetic Show - S00E01.mkv"));
    touch(media.join("Movies").join("Synthetic Movie (2008) [tvdbid-2001]").join("Synthetic Movie (2008).mkv"));

    let plugin_dir = bundled.join("tvdb");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::copy(manifest.join("plugin.json"), plugin_dir.join("plugin.json")).unwrap();
    std::fs::copy(manifest.join("LICENSE"), plugin_dir.join("LICENSE")).unwrap();
    let plugin = built("jellyfin-rust-plugin-tvdb", "jellyfin-rust-plugin-tvdb");
    std::fs::copy(&plugin, plugin_dir.join("jellyfin-rust-plugin-tvdb")).unwrap();
    let server = built("jf-server", "jf-server");

    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let log = root.join("server.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(server)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &root)
        .env("RUST_LOG", "info")
        .args(["--host", "127.0.0.1", "--port", &port.to_string(), "--hwaccel", "none"])
        .arg("--data-dir")
        .arg(&data)
        .arg("--media-dir")
        .arg(&media)
        .arg("--web-dir")
        .arg(&web)
        .arg("--bundled-plugins-dir")
        .arg(&bundled)
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .expect("start jf-server");
    Server { child, base: format!("http://127.0.0.1:{port}"), log, root }
}

struct Api {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Api {
    async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self.http.request(method, format!("{}{path}", self.base)).header("X-Emby-Token", &self.token);
        if let Some(body) = body {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap_or_else(|e| panic!("{path}: {e}"));
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    async fn get(&self, path: &str) -> Value {
        let (st, v) = self.send(reqwest::Method::GET, path, None).await;
        assert_eq!(st, 200, "GET {path}: {v}");
        v
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let (st, v) = self.send(reqwest::Method::POST, path, Some(body)).await;
        assert!((200..300).contains(&st), "POST {path}: {st} {v}");
        v
    }
}

/// Polls `check` until it gives a value, for at most 20 s.
async fn until<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(v) = check().await {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn setup(server: &Server, fake: &crate::support::FakeTvdb) -> (Api, String) {
    let http = reqwest::Client::new();
    until("the server", || {
        let (http, base) = (http.clone(), server.base.clone());
        async move { http.get(format!("{base}/health")).send().await.ok().filter(|r| r.status().is_success()) }
    })
    .await;
    let base = &server.base;
    let st = http.post(format!("{base}/Startup/User")).json(&json!({ "Name": "admin", "Password": PASSWORD })).send().await.unwrap();
    assert!(st.status().is_success(), "{}", st.status());
    http.post(format!("{base}/Startup/Complete")).send().await.unwrap();
    let auth: Value = http
        .post(format!("{base}/Users/AuthenticateByName"))
        .header("X-Emby-Authorization", r#"MediaBrowser Client="e2e", Device="e2e", DeviceId="e2e-1", Version="1""#)
        .json(&json!({ "Username": "admin", "Pw": PASSWORD }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let api = Api { http, base: base.clone(), token: auth["AccessToken"].as_str().unwrap().to_owned() };
    let user_id = auth["User"]["Id"].as_str().unwrap().to_owned();

    // A bundled plugin waits for an admin to enable it, then answers `initialize` shortly after.
    let plugins = api.get("/Plugins").await;
    let listed = plugins.as_array().unwrap().iter().find(|p| p["Name"] == "TheTVDB").expect("bundled plugin listed").clone();
    assert_eq!(listed["Status"], "Disabled", "bundled plugins start disabled: {listed}");
    api.post(&format!("/Plugins/{PLUGIN_ID}/{}/Enable", listed["Version"].as_str().unwrap()), json!({})).await;
    let tvdb = until("the plugin to start", || async {
        let plugins = api.get("/Plugins").await;
        let tvdb = plugins.as_array().unwrap().iter().find(|p| p["Name"] == "TheTVDB").expect("bundled plugin listed").clone();
        (tvdb["StatusMessage"] != "Starting").then_some(tvdb)
    })
    .await;
    assert!(tvdb["StatusMessage"].as_str().unwrap_or("").contains("API key"), "not configured yet: {tvdb}");
    api.post(
        &format!("/Plugins/{PLUGIN_ID}/Configuration"),
        json!({ "apiKey": crate::support::API_KEY, "apiBaseUrl": fake.base_url(), "updateSeriesScheduledTask": true }),
    )
    .await;
    (api, user_id)
}

async fn add_library(api: &Api, media: &Path, name: &str, kind: &str) {
    let path = media.join(name).to_string_lossy().to_string();
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    api.post(&format!("/Library/VirtualFolders?name={name}&collectionType={kind}&paths={}", enc(&path)), json!({})).await;
    let folders = api.get("/Library/VirtualFolders").await;
    let id = folders.as_array().unwrap().iter().find(|f| f["Name"] == name).unwrap()["ItemId"].as_str().unwrap().to_owned();
    let off = json!(["TheMovieDb", "TVMaze"]);
    api.post(
        "/Library/VirtualFolders/LibraryOptions",
        json!({ "Id": id, "LibraryOptions": { "DisabledMetadataFetchers": off, "DisabledImageFetchers": off } }),
    )
    .await;
}

async fn one(api: &Api, kind: &str) -> Value {
    until(kind, || async {
        let found = api.get(&format!("/Items?IncludeItemTypes={kind}&Recursive=true")).await;
        found["Items"].as_array().and_then(|i| i.first().cloned())
    })
    .await
}

async fn episodes(api: &Api, series: &str, extra: &str) -> Vec<Value> {
    api.get(&format!("/Shows/{series}/Episodes?{extra}")).await["Items"].as_array().unwrap().clone()
}

fn find(eps: &[Value], season: i64, number: i64) -> Option<&Value> {
    eps.iter().find(|e| e["ParentIndexNumber"] == season && e["IndexNumber"] == number)
}

#[tokio::test]
async fn tvdb_plugin_end_to_end() {
    let fake = crate::support::fake_tvdb().await;
    let server = start_server();
    let (api, user_id) = setup(&server, &fake).await;
    let media = server.root.join("media");
    add_library(&api, &media, "Shows", "tvshows").await;
    add_library(&api, &media, "Movies", "movies").await;
    api.post("/Library/Refresh", json!({})).await;

    // Series, from TheTVDB, once the scan has added its three files.
    let series = one(&api, "Series").await;
    let sid = series["Id"].as_str().unwrap().to_owned();
    until("the scan", || async { (episodes(&api, &sid, "").await.len() == 3).then_some(()) }).await;
    api.post(&format!("/Items/{sid}/Refresh?MetadataRefreshMode=FullRefresh"), json!({})).await;
    let s = api.get(&format!("/Items/{sid}")).await;
    assert_eq!(s["Name"], "Synthetic Show");
    assert_eq!(s["Overview"], "A show invented for tests.");
    assert_eq!(s["Status"], "Ended");
    assert_eq!(s["AirDays"], json!(["Monday", "Thursday"]));
    assert_eq!(s["ProviderIds"]["Tvdb"], "1001");
    assert_eq!(s["ProviderIds"]["Imdb"], "tt0000001");
    assert_eq!(s["ProviderIds"]["Tmdb"], "5001");
    let links: Vec<&str> = s["ExternalUrls"].as_array().unwrap().iter().map(|l| l["Url"].as_str().unwrap()).collect();
    assert!(links.contains(&"https://www.thetvdb.com/series/synthetic-show"), "{links:?}");

    // Episodes, in aired order; S01E02 and season 2 are missing.
    for e in episodes(&api, &sid, "").await {
        api.post(&format!("/Items/{}/Refresh?MetadataRefreshMode=FullRefresh", e["Id"].as_str().unwrap()), json!({})).await;
    }
    let eps = episodes(&api, &sid, "").await;
    assert_eq!(find(&eps, 1, 1).unwrap()["Name"], "Pilot Test");
    assert_eq!(find(&eps, 0, 1).unwrap()["Name"], "A Holiday Special");
    assert!(find(&eps, 1, 2).is_none(), "missing episodes are hidden by default");
    api.post(&format!("/Users/{user_id}/Configuration"), json!({ "DisplayMissingEpisodes": true })).await;
    let eps = episodes(&api, &sid, "").await;
    let missing = find(&eps, 1, 2).expect("S01E02 is listed as missing");
    assert_eq!(missing["LocationType"], "Virtual");
    assert_eq!(missing["Name"], "Second Try");

    // Images TheTVDB offers (the fixture URLs are not downloadable, by design of the fake).
    let images = api.get(&format!("/Items/{sid}/RemoteImages?IncludeAllLanguages=true")).await;
    let types: Vec<&str> = images["Images"].as_array().unwrap().iter().map(|i| i["Type"].as_str().unwrap()).collect();
    assert!(types.contains(&"Primary") && types.contains(&"Backdrop"), "{types:?}");
    assert_eq!(images["Providers"], json!(["TheTVDB"]));

    // Absolute order: the S01E03 file becomes TheTVDB's third episode.
    let s03 = find(&eps, 1, 3).unwrap()["Id"].as_str().unwrap().to_owned();
    api.post(&format!("/Items/{sid}"), json!({ "DisplayOrder": "absolute" })).await;
    until("the absolute-order refresh", || async {
        let e = api.get(&format!("/Items/{s03}")).await;
        (e["Name"] == "Return").then_some(())
    })
    .await;

    // Movie.
    let movie = one(&api, "Movie").await;
    let mid = movie["Id"].as_str().unwrap().to_owned();
    api.post(&format!("/Items/{mid}/Refresh?MetadataRefreshMode=FullRefresh"), json!({})).await;
    let m = api.get(&format!("/Items/{mid}")).await;
    assert_eq!(m["Name"], "Synthetic Movie");
    assert_eq!(m["ProductionYear"], 2008);
    assert_eq!(m["ProviderIds"]["Tvdb"], "2001");

    // A person's page fetches the biography.
    api.get("/Persons/Ada%20Example").await;
    until("the person's biography", || async {
        let p = api.get("/Persons/Ada%20Example").await;
        (p["Overview"] == "Ada Example is an actor invented for tests.").then_some(())
    })
    .await;

    // Identify finds TheTVDB matches.
    let found = api.post("/Items/RemoteSearch/Series", json!({ "SearchInfo": { "Name": "Synthetic Show" }, "ItemId": sid })).await;
    assert!(found.as_array().unwrap().iter().any(|r| r["SearchProviderName"] == "TheTVDB" && r["ProviderIds"]["Tvdb"] == "1001"), "{found}");

    // The update task refreshes the series TheTVDB says changed.
    let task = format!("{PLUGIN_ID}.CheckForMetadataUpdates");
    let tasks = api.get("/ScheduledTasks").await;
    assert!(tasks.as_array().unwrap().iter().any(|t| t["Key"] == task.as_str() && t["Category"] == "TheTVDB"), "{tasks}");
    api.post(&format!("/ScheduledTasks/Running/{task}"), json!({})).await;
    let result = until("the update task", || async {
        let t = api.get(&format!("/ScheduledTasks/{task}")).await;
        (t["State"] == "Idle" && !t["LastExecutionResult"].is_null()).then(|| t["LastExecutionResult"].clone())
    })
    .await;
    assert_eq!(result["Status"], "Completed", "{result}");
    assert!(fake.requests().iter().any(|r| r.path == "/updates"), "the task asked TheTVDB for updates");
    let log = without_colours(&std::fs::read_to_string(&server.log).unwrap());
    assert!(log.lines().any(|l| l.contains(&task) && l.contains("refreshed=1")), "the series was refreshed:\n{log}");
}

/// The log without terminal colour codes (`ESC [ … m`).
fn without_colours(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    let mut chars = log.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}
