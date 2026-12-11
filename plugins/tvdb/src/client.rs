//! TheTVDB v4 API client: logs in with the user's key (and PIN), keeps the token, logs in again
//! once when a token stops working, and waits out one rate-limit answer.

use std::time::Duration;

use jf_plugin_sdk::RpcError;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::model::*;

/// The longest `Retry-After` the client waits for before giving up with `RateLimited`.
const MAX_RETRY_WAIT_SECS: u64 = 10;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum TvdbError {
    #[error("TheTVDB API key missing: add your own API key in the plugin's settings")]
    NotConfigured,
    #[error("TheTVDB rejected the API key (or the subscriber PIN)")]
    InvalidKey,
    #[error("not found on TheTVDB")]
    NotFound,
    #[error("TheTVDB is limiting requests; try again later")]
    RateLimited { retry_after: Option<u64> },
    #[error("TheTVDB answered {status}: {message}")]
    Http { status: u16, message: String },
    #[error("TheTVDB could not be reached: {0}")]
    Network(String),
    #[error("unexpected answer from TheTVDB: {0}")]
    Decode(String),
}

impl TvdbError {
    /// The protocol error for the server.
    pub fn to_rpc(&self) -> RpcError {
        match self {
            TvdbError::NotConfigured | TvdbError::InvalidKey => RpcError::not_configured(self.to_string()),
            TvdbError::RateLimited { .. } => RpcError::rate_limited(self.to_string()),
            _ => RpcError::internal(self.to_string()),
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    data: Value,
    #[serde(default)]
    links: Option<Links>,
}

#[derive(Deserialize, Default)]
struct Links {
    next: Option<String>,
}

pub struct TvdbClient {
    base_url: String,
    api_key: String,
    pin: Option<String>,
    http: reqwest::Client,
    token: Mutex<Option<String>>,
}

impl TvdbClient {
    pub fn new(base_url: String, api_key: String, pin: Option<String>, http: reqwest::Client) -> Self {
        TvdbClient { base_url: base_url.trim_end_matches('/').to_owned(), api_key, pin, http, token: Mutex::new(None) }
    }

    /// The HTTP client the plugin uses.
    pub fn http_client() -> reqwest::Client {
        reqwest::Client::builder()
            .user_agent(concat!("jellyfin-rust-plugin-tvdb/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default()
    }

    async fn login(&self) -> Result<String, TvdbError> {
        if self.api_key.is_empty() {
            return Err(TvdbError::NotConfigured);
        }
        let mut body = json!({ "apikey": self.api_key });
        if let Some(pin) = &self.pin {
            body["pin"] = json!(pin);
        }
        let resp = self
            .http
            .post(format!("{}/login", self.base_url))
            .json(&body)
            .send()
            .await
            .map_err(|e| TvdbError::Network(e.to_string()))?;
        match resp.status().as_u16() {
            200 => {}
            401 | 403 => return Err(TvdbError::InvalidKey),
            status => return Err(TvdbError::Http { status, message: resp.text().await.unwrap_or_default() }),
        }
        let env: Envelope = resp.json().await.map_err(|e| TvdbError::Decode(e.to_string()))?;
        env.data
            .get("token")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| TvdbError::Decode("no token in the login answer".into()))
    }

    /// Checks the key (and PIN) by logging in.
    pub async fn check_key(&self) -> Result<(), TvdbError> {
        let token = self.login().await?;
        *self.token.lock().await = Some(token);
        Ok(())
    }

    async fn token(&self) -> Result<String, TvdbError> {
        let mut token = self.token.lock().await;
        if let Some(t) = token.as_ref() {
            return Ok(t.clone());
        }
        let t = self.login().await?;
        *token = Some(t.clone());
        Ok(t)
    }

    async fn get_envelope(&self, path: &str, query: &[(&str, String)]) -> Result<Envelope, TvdbError> {
        let mut relogged = false;
        let mut waited = false;
        loop {
            let token = self.token().await?;
            let resp = self
                .http
                .get(format!("{}{path}", self.base_url))
                .query(query)
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|e| TvdbError::Network(e.to_string()))?;
            match resp.status().as_u16() {
                200 => return resp.json().await.map_err(|e| TvdbError::Decode(e.to_string())),
                401 if !relogged => {
                    // The token expired or was revoked: log in again, once.
                    relogged = true;
                    *self.token.lock().await = None;
                }
                401 | 403 => return Err(TvdbError::InvalidKey),
                404 => return Err(TvdbError::NotFound),
                429 => {
                    let retry_after = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok());
                    let wait = retry_after.unwrap_or(1);
                    if waited || wait > MAX_RETRY_WAIT_SECS {
                        return Err(TvdbError::RateLimited { retry_after });
                    }
                    waited = true;
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
                status => {
                    return Err(TvdbError::Http { status, message: resp.text().await.unwrap_or_default() });
                }
            }
        }
    }

    /// GET `path`, unwrapping TheTVDB's `{status, data}` answer.
    pub async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T, TvdbError> {
        let env = self.get_envelope(path, query).await?;
        serde_json::from_value(env.data).map_err(|e| TvdbError::Decode(format!("{path}: {e}")))
    }

    /// GET every page of a list endpoint.
    async fn get_all_pages<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<Vec<T>, TvdbError> {
        let mut out = Vec::new();
        for page in 0u32.. {
            let mut q = query.to_vec();
            q.push(("page", page.to_string()));
            let env = self.get_envelope(path, &q).await?;
            let items: Vec<T> = serde_json::from_value(env.data).map_err(|e| TvdbError::Decode(format!("{path}: {e}")))?;
            let done = items.is_empty() || env.links.and_then(|l| l.next).is_none();
            out.extend(items);
            if done || page >= 1000 {
                break;
            }
        }
        Ok(out)
    }

    pub async fn search(&self, query: &str, kind: &str, limit: u32) -> Result<Vec<SearchResult>, TvdbError> {
        self.get("/search", &[("query", query.to_owned()), ("type", kind.to_owned()), ("limit", limit.to_string())]).await
    }

    /// Looks a record up by an IMDb, TheMovieDb, Zap2It, TVMaze or EIDR id.
    pub async fn search_remote_id(&self, id: &str) -> Result<Vec<RemoteIdResult>, TvdbError> {
        self.get(&format!("/search/remoteid/{}", encode(id)), &[]).await
    }

    pub async fn series_extended(&self, id: i64, meta: Option<&str>, short: bool) -> Result<SeriesExtended, TvdbError> {
        let mut q = vec![("short", short.to_string())];
        if let Some(meta) = meta {
            q.push(("meta", meta.to_owned()));
        }
        self.get(&format!("/series/{id}/extended"), &q).await
    }

    /// Episodes of a series in a season type (official, dvd, absolute, …), every page merged.
    pub async fn series_episodes(
        &self,
        id: i64,
        season_type: &str,
        season: Option<i32>,
        episode: Option<i32>,
        air_date: Option<&str>,
    ) -> Result<SeriesEpisodes, TvdbError> {
        let mut q = Vec::new();
        if let Some(s) = season {
            q.push(("season", s.to_string()));
        }
        if let Some(e) = episode {
            q.push(("episodeNumber", e.to_string()));
        }
        if let Some(d) = air_date {
            q.push(("airDate", d.to_owned()));
        }
        let path = format!("/series/{id}/episodes/{}", encode(season_type));
        self.episode_pages(&path, &q).await
    }

    /// Every episode of a series in a season type, with names and overviews in `lang` (a TheTVDB
    /// code); a text missing in that language is empty.
    pub async fn series_episodes_in(&self, id: i64, season_type: &str, lang: &str) -> Result<SeriesEpisodes, TvdbError> {
        let path = format!("/series/{id}/episodes/{}/{}", encode(season_type), encode(lang));
        self.episode_pages(&path, &[]).await
    }

    async fn episode_pages(&self, path: &str, q: &[(&str, String)]) -> Result<SeriesEpisodes, TvdbError> {
        let mut out = SeriesEpisodes::default();
        for page in 0u32.. {
            let mut pq = q.to_vec();
            pq.push(("page", page.to_string()));
            let env = self.get_envelope(path, &pq).await?;
            let part: SeriesEpisodes = serde_json::from_value(env.data).map_err(|e| TvdbError::Decode(format!("{path}: {e}")))?;
            let done = part.episodes.is_empty() || env.links.and_then(|l| l.next).is_none();
            if out.series.is_none() {
                out.series = part.series;
            }
            out.episodes.extend(part.episodes);
            if done || page >= 1000 {
                break;
            }
        }
        Ok(out)
    }

    pub async fn season_extended(&self, id: i64) -> Result<SeasonExtended, TvdbError> {
        self.get(&format!("/seasons/{id}/extended"), &[("meta", "translations".into())]).await
    }

    pub async fn episode_extended(&self, id: i64) -> Result<EpisodeExtended, TvdbError> {
        self.get(&format!("/episodes/{id}/extended"), &[("meta", "translations".into())]).await
    }

    pub async fn movie_extended(&self, id: i64) -> Result<MovieExtended, TvdbError> {
        self.get(&format!("/movies/{id}/extended"), &[("meta", "translations".into()), ("short", "false".into())]).await
    }

    pub async fn people_extended(&self, id: i64) -> Result<PeopleExtended, TvdbError> {
        self.get(&format!("/people/{id}/extended"), &[("meta", "translations".into())]).await
    }

    /// The series with its artworks, optionally of one language and artwork type.
    pub async fn series_artworks(&self, id: i64, lang: Option<&str>, kind: Option<i64>) -> Result<SeriesExtended, TvdbError> {
        let mut q = Vec::new();
        if let Some(l) = lang {
            q.push(("lang", l.to_owned()));
        }
        if let Some(k) = kind {
            q.push(("type", k.to_string()));
        }
        self.get(&format!("/series/{id}/artworks"), &q).await
    }

    pub async fn artwork_types(&self) -> Result<Vec<ArtworkType>, TvdbError> {
        self.get("/artwork/types", &[]).await
    }

    pub async fn languages(&self) -> Result<Vec<Language>, TvdbError> {
        self.get("/languages", &[]).await
    }

    pub async fn countries(&self) -> Result<Vec<Country>, TvdbError> {
        self.get("/countries", &[]).await
    }

    /// Changes since `since` (unix seconds), every page.
    pub async fn updates(&self, since: i64, kind: Option<&str>, action: Option<&str>) -> Result<Vec<EntityUpdate>, TvdbError> {
        let mut q = vec![("since", since.to_string())];
        if let Some(k) = kind {
            q.push(("type", k.to_owned()));
        }
        if let Some(a) = action {
            q.push(("action", a.to_owned()));
        }
        self.get_all_pages("/updates", &q).await
    }

    pub async fn series_translation(&self, id: i64, lang: &str) -> Result<Translation, TvdbError> {
        self.get(&format!("/series/{id}/translations/{}", encode(lang)), &[]).await
    }

    pub async fn episode_translation(&self, id: i64, lang: &str) -> Result<Translation, TvdbError> {
        self.get(&format!("/episodes/{id}/translations/{}", encode(lang)), &[]).await
    }
}

/// Percent-encodes a path segment.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
