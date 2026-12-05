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
    if let Some(w) = window() {
        if let Ok(hist) = w.history()
            && hist.length().unwrap_or(0) > 1
        {
            let _ = hist.back();
            return;
        }
        let _ = w.location().set_hash("#/home");
    }
}

fn encode_param(s: &str) -> String {
    js_sys::encode_uri_component(s)
        .as_string()
        .unwrap_or_else(|| s.to_string())
}

fn decode_param(s: &str) -> String {
    js_sys::decode_uri_component(&s.replace('+', " "))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| s.to_string())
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
