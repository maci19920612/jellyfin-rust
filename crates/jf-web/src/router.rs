use web_sys::window;

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    Home,
    Favorites,
    Movies,
    Shows,
    Music,
    Library { parent_id: String, title: String },
    ItemDetail(String),
    Video {
        item_id: String,
        audio_idx: Option<i32>,
        subtitle_idx: Option<i32>,
        restart: bool,
    },
    Search,
    LiveTv,
    SyncPlay,
    Settings { section: Option<String> },
    QuickConnect,
    Dashboard { tab: String },
    /// A person's page, by name.
    Person(String),
}

impl Route {
    pub fn to_hash(&self) -> String {
        match self {
            Route::Home => "#/home".to_string(),
            Route::Favorites => "#/favorites".to_string(),
            Route::Movies => "#/movies".to_string(),
            Route::Shows => "#/shows".to_string(),
            Route::Music => "#/music".to_string(),
            Route::Library { parent_id, title } => {
                format!(
                    "#/library?parentId={}&title={}",
                    encode_param(parent_id),
                    encode_param(title)
                )
            }
            Route::ItemDetail(id) => format!("#/details?id={}", encode_param(id)),
            Route::Video {
                item_id,
                audio_idx,
                subtitle_idx,
                restart,
            } => {
                let mut h = format!("#/video?id={}", encode_param(item_id));
                if let Some(a) = audio_idx {
                    h.push_str(&format!("&audio={a}"));
                }
                if let Some(s) = subtitle_idx {
                    h.push_str(&format!("&sub={s}"));
                }
                if *restart {
                    h.push_str("&restart=1");
                }
                h
            }
            Route::Search => "#/search".to_string(),
            Route::LiveTv => "#/livetv".to_string(),
            Route::SyncPlay => "#/syncplay".to_string(),
            Route::Settings { section } => match section {
                Some(sec) if !sec.is_empty() => format!("#/settings?section={}", encode_param(sec)),
                _ => "#/settings".to_string(),
            },
            Route::QuickConnect => "#/quickconnect".to_string(),
            Route::Person(name) => format!("#/person?name={}", encode_param(name)),
            Route::Dashboard { tab } => format!("#/dashboard?tab={}", encode_param(tab)),
        }
    }

    pub fn from_hash(raw: &str) -> Self {
        let trimmed = raw.trim_start_matches('#').trim_start_matches('/');
        let (path, qs) = match trimmed.split_once('?') {
            Some((p, q)) => (p, q),
            None => (trimmed, ""),
        };
        let params = parse_query(qs);
        let get = |k: &str| -> Option<String> {
            params
                .iter()
                .find(|(pk, _)| pk.eq_ignore_ascii_case(k))
                .map(|(_, v)| v.clone())
        };

        match path.to_ascii_lowercase().as_str() {
            "" | "home" => {
                if get("tab").as_deref() == Some("1") {
                    Route::Favorites
                } else {
                    Route::Home
                }
            }
            "favorites" => Route::Favorites,
            "movies" => Route::Movies,
            "shows" | "tv" => Route::Shows,
            "music" => Route::Music,
            "library" | "list" => {
                let parent_id = get("parentId").unwrap_or_default();
                let title = get("title").unwrap_or_else(|| "Library".to_string());
                if parent_id.is_empty() {
                    Route::Home
                } else {
                    Route::Library { parent_id, title }
                }
            }
            "details" => match get("id") {
                Some(id) if !id.is_empty() => Route::ItemDetail(id),
                _ => Route::Home,
            },
            "video" => match get("id") {
                Some(item_id) if !item_id.is_empty() => Route::Video {
                    item_id,
                    audio_idx: get("audio").and_then(|v| v.parse().ok()),
                    subtitle_idx: get("sub").and_then(|v| v.parse().ok()),
                    restart: get("restart").as_deref() == Some("1"),
                },
                _ => Route::Home,
            },
            "search" => Route::Search,
            "livetv" => Route::LiveTv,
            "syncplay" => Route::SyncPlay,
            "myprofile" => Route::Settings {
                section: Some("profile".to_string()),
            },
            "settings" | "mypreferencesmenu" => Route::Settings {
                section: get("section").filter(|s| !s.is_empty()),
            },
            "quickconnect" => Route::QuickConnect,
            "person" => match get("name") {
                Some(name) if !name.trim().is_empty() => Route::Person(name),
                _ => Route::Home,
            },
            "dashboard" => Route::Dashboard {
                tab: get("tab").unwrap_or_else(|| "dashboard".to_string()),
            },
            _ => Route::Home,
        }
    }
}

pub fn current_route() -> Route {
    let hash = window()
        .and_then(|w| w.location().hash().ok())
        .unwrap_or_default();
    Route::from_hash(&hash)
}

pub fn push_route(route: &Route) {
    let target = route.to_hash();
    if let Some(w) = window() {
        let cur = w.location().hash().unwrap_or_default();
        if cur != target {
            let _ = w.location().set_hash(&target);
        }
    }
}

pub fn replace_route(route: &Route) {
    let target = route.to_hash();
    if let Some(w) = window() {
        if let Ok(hist) = w.history()
            && hist
                .replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&target))
                .is_ok()
        {
            return;
        }
        let _ = w.location().set_hash(&target);
    }
}

pub fn navigate_back() {
    navigate_back_or(Route::Home);
}

pub fn navigate_back_or(fallback: Route) {
    if let Some(w) = window() {
        let before = w.location().hash().unwrap_or_default();
        if let Ok(hist) = w.history()
            && hist.length().unwrap_or(0) > 1
        {
            let _ = hist.back();
            // iOS Safari / standalone PWA fallback: if history.back() did not
            // change the hash (e.g. player was opened directly or prior entry
            // wasn't a hash route), navigate explicitly to the fallback route.
            #[cfg(target_arch = "wasm32")]
            {
                let fallback_hash = fallback.to_hash();
                gloo_timers::callback::Timeout::new(180, move || {
                    if let Some(win) = window() {
                        let after = win.location().hash().unwrap_or_default();
                        if after == before {
                            let _ = win.location().set_hash(&fallback_hash);
                        }
                    }
                })
                .forget();
            }
            #[cfg(not(target_arch = "wasm32"))]
            let _ = (&before, &fallback);
            return;
        }
        let _ = w.location().set_hash(&fallback.to_hash());
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn encode_param(s: &str) -> String {
    js_sys::encode_uri_component(s)
        .as_string()
        .unwrap_or_else(|| s.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn encode_param(s: &str) -> String {
    s.replace(' ', "%20")
}

#[cfg(target_arch = "wasm32")]
fn decode_param(s: &str) -> String {
    js_sys::decode_uri_component(&s.replace('+', " "))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| s.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_param(s: &str) -> String {
    s.replace('+', " ").replace("%20", " ")
}

fn parse_query(qs: &str) -> Vec<(String, String)> {
    qs.split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (decode_param(k), decode_param(v)),
            None => (decode_param(pair), String::new()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_hash_roundtrip_all_views() {
        let cases = vec![
            (Route::Home, "#/home"),
            (Route::Favorites, "#/favorites"),
            (Route::Movies, "#/movies"),
            (Route::Shows, "#/shows"),
            (Route::Music, "#/music"),
            (
                Route::Library {
                    parent_id: "lib1".into(),
                    title: "My Movies".into(),
                },
                "#/library?parentId=lib1&title=My%20Movies",
            ),
            (Route::ItemDetail("item42".into()), "#/details?id=item42"),
            (
                Route::Video {
                    item_id: "ep5".into(),
                    audio_idx: Some(1),
                    subtitle_idx: Some(18),
                    restart: true,
                },
                "#/video?id=ep5&audio=1&sub=18&restart=1",
            ),
            (Route::Search, "#/search"),
            (Route::LiveTv, "#/livetv"),
            (Route::SyncPlay, "#/syncplay"),
            (Route::Settings { section: None }, "#/settings"),
            (
                Route::Settings {
                    section: Some("subtitles".into()),
                },
                "#/settings?section=subtitles",
            ),
            (Route::QuickConnect, "#/quickconnect"),
            (Route::Person("Ada Example".into()), "#/person?name=Ada%20Example"),
            (
                Route::Dashboard {
                    tab: "playback-transcoding".into(),
                },
                "#/dashboard?tab=playback-transcoding",
            ),
        ];

        for (route, expected_hash) in cases {
            assert_eq!(route.to_hash(), expected_hash);
            assert_eq!(Route::from_hash(expected_hash), route);
        }
    }

    #[test]
    fn route_aliases_and_defaults() {
        assert_eq!(Route::from_hash(""), Route::Home);
        assert_eq!(Route::from_hash("#/home?tab=1"), Route::Favorites);
        assert_eq!(
            Route::from_hash("#/myprofile"),
            Route::Settings {
                section: Some("profile".into())
            }
        );
        assert_eq!(
            Route::from_hash("#/mypreferencesmenu"),
            Route::Settings { section: None }
        );
        assert_eq!(
            Route::from_hash("#/dashboard"),
            Route::Dashboard {
                tab: "dashboard".into()
            }
        );
    }
}
