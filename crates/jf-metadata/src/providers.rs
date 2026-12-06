use std::collections::HashMap;

use std::sync::OnceLock;
use std::time::Duration;

use reqwest::Client;

fn shared_http_client() -> Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .user_agent("Jellyfin-Rust/0.1.0")
                .timeout(Duration::from_secs(10))
                .pool_max_idle_per_host(4)
                .build()
                .unwrap_or_else(|_| Client::new())
        })
        .clone()
}
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RemoteSearchResult {
    pub name: String,
    pub production_year: Option<i32>,
    pub overview: Option<String>,
    pub image_url: Option<String>,
    pub search_provider_name: String,
    pub provider_ids: HashMap<String, String>,
}

#[derive(Clone)]
pub struct TmdbProvider {
    client: Client,
    api_key: String,
}

#[derive(Debug, Deserialize)]
struct TmdbSearchResponse {
    #[serde(default)]
    results: Vec<TmdbEntry>,
}

#[derive(Debug, Deserialize)]
struct TmdbEntry {
    id: u64,
    title: Option<String>,
    name: Option<String>,
    overview: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    poster_path: Option<String>,
}

impl TmdbProvider {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            client: shared_http_client(),
            api_key: api_key.into(),
        }
    }

    pub async fn search_movie(
        &self,
        query: &str,
        year: Option<i32>,
    ) -> Result<Vec<RemoteSearchResult>, reqwest::Error> {
        let mut params = vec![
            ("api_key", self.api_key.clone()),
            ("query", query.to_string()),
        ];
        if let Some(y) = year {
            params.push(("year", y.to_string()));
        }
        let resp: TmdbSearchResponse = self
            .client
            .get("https://api.themoviedb.org/3/search/movie")
            .query(&params)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(resp.results.into_iter().map(map_tmdb_entry).collect())
    }

    pub async fn search_series(
        &self,
        query: &str,
        year: Option<i32>,
    ) -> Result<Vec<RemoteSearchResult>, reqwest::Error> {
        let mut params = vec![
            ("api_key", self.api_key.clone()),
            ("query", query.to_string()),
        ];
        if let Some(y) = year {
            params.push(("first_air_date_year", y.to_string()));
        }
        let resp: TmdbSearchResponse = self
            .client
            .get("https://api.themoviedb.org/3/search/tv")
            .query(&params)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(resp.results.into_iter().map(map_tmdb_entry).collect())
    }
}

fn map_tmdb_entry(e: TmdbEntry) -> RemoteSearchResult {
    let name = e.title.or(e.name).unwrap_or_else(|| "Unknown".to_string());
    let year = e
        .release_date
        .or(e.first_air_date)
        .and_then(|d| d.get(0..4)?.parse::<i32>().ok());
    let image_url = e.poster_path.map(|p| format!("https://image.tmdb.org/t/p/w500{p}"));
    let mut provider_ids = HashMap::new();
    provider_ids.insert("Tmdb".to_string(), e.id.to_string());
    RemoteSearchResult {
        name,
        production_year: year,
        overview: e.overview.filter(|s| !s.is_empty()),
        image_url,
        search_provider_name: "TheMovieDb".to_string(),
        provider_ids,
    }
}

#[derive(Clone)]
pub struct MusicBrainzProvider {
    client: Client,
}

#[derive(Debug, Deserialize)]
struct MbArtistResponse {
    #[serde(default)]
    artists: Vec<MbArtist>,
}

#[derive(Debug, Deserialize)]
struct MbArtist {
    id: String,
    name: String,
    disambiguation: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct MbReleaseGroupResponse {
    #[serde(default)]
    release_groups: Vec<MbReleaseGroup>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct MbReleaseGroup {
    id: String,
    title: String,
    first_release_date: Option<String>,
}

impl Default for MusicBrainzProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl MusicBrainzProvider {
    pub fn new() -> Self {
        let client = shared_http_client();
        Self { client }
    }

    pub async fn search_artist(&self, query: &str) -> Result<Vec<RemoteSearchResult>, reqwest::Error> {
        let resp: MbArtistResponse = self
            .client
            .get("https://musicbrainz.org/ws/2/artist")
            .query(&[("query", query), ("fmt", "json"), ("limit", "10")])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(resp
            .artists
            .into_iter()
            .map(|a| {
                let mut ids = HashMap::new();
                ids.insert("MusicBrainzArtist".to_string(), a.id);
                RemoteSearchResult {
                    name: a.name,
                    production_year: None,
                    overview: a.disambiguation,
                    image_url: None,
                    search_provider_name: "MusicBrainz".to_string(),
                    provider_ids: ids,
                }
            })
            .collect())
    }

    pub async fn search_album(&self, query: &str) -> Result<Vec<RemoteSearchResult>, reqwest::Error> {
        let resp: MbReleaseGroupResponse = self
            .client
            .get("https://musicbrainz.org/ws/2/release-group")
            .query(&[("query", query), ("fmt", "json"), ("limit", "10")])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(resp
            .release_groups
            .into_iter()
            .map(|rg| {
                let mut ids = HashMap::new();
                ids.insert("MusicBrainzReleaseGroup".to_string(), rg.id);
                let year = rg
                    .first_release_date
                    .and_then(|d| d.get(0..4)?.parse::<i32>().ok());
                RemoteSearchResult {
                    name: rg.title,
                    production_year: year,
                    overview: None,
                    image_url: None,
                    search_provider_name: "MusicBrainz".to_string(),
                    provider_ids: ids,
                }
            })
            .collect())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TvMazeCastMember {
    pub name: String,
    pub role: Option<String>,
    #[serde(rename = "Type")]
    pub person_type: String,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TvMazeShowMetadata {
    pub name: String,
    pub overview: Option<String>,
    pub premiered_year: Option<i32>,
    pub rating: Option<f64>,
    pub genres: Vec<String>,
    pub studio: Option<String>,
    pub poster_url: Option<String>,
    pub season_posters: HashMap<i32, String>,
    pub cast: Vec<TvMazeCastMember>,
}

#[derive(Debug, Deserialize)]
struct TvMazeImage {
    original: Option<String>,
    medium: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TvMazeRating {
    average: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct TvMazeSeason {
    number: Option<i32>,
    image: Option<TvMazeImage>,
}

#[derive(Debug, Deserialize)]
struct TvMazePerson {
    name: String,
    image: Option<TvMazeImage>,
}

#[derive(Debug, Deserialize)]
struct TvMazeCharacter {
    name: String,
}

#[derive(Debug, Deserialize)]
struct TvMazeCastEntry {
    person: TvMazePerson,
    character: Option<TvMazeCharacter>,
}

#[derive(Debug, Deserialize)]
struct TvMazeNetwork {
    name: String,
}

#[derive(Debug, Deserialize)]
struct TvMazeEmbedded {
    #[serde(default)]
    seasons: Vec<TvMazeSeason>,
    #[serde(default)]
    cast: Vec<TvMazeCastEntry>,
}

#[derive(Debug, Deserialize)]
struct TvMazeShowResponse {
    name: String,
    summary: Option<String>,
    premiered: Option<String>,
    #[serde(default)]
    genres: Vec<String>,
    rating: Option<TvMazeRating>,
    network: Option<TvMazeNetwork>,
    #[serde(rename = "webChannel")]
    web_channel: Option<TvMazeNetwork>,
    image: Option<TvMazeImage>,
    #[serde(rename = "_embedded")]
    embedded: Option<TvMazeEmbedded>,
}

/// Zero-config public TV metadata & cover art provider (TVMaze API).
#[derive(Clone)]
pub struct TvMazeProvider {
    client: Client,
}

impl Default for TvMazeProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl TvMazeProvider {
    pub fn new() -> Self {
        let client = shared_http_client();
        Self { client }
    }

    pub async fn fetch_show(&self, series_name: &str) -> Option<TvMazeShowMetadata> {
        let resp = self
            .client
            .get("https://api.tvmaze.com/singlesearch/shows")
            .query(&[
                ("q", series_name),
                ("embed[]", "seasons"),
                ("embed[]", "cast"),
            ])
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let show: TvMazeShowResponse = resp.json().await.ok()?;
        let poster_url = show
            .image
            .and_then(|img| img.original.or(img.medium));
        let mut season_posters = HashMap::new();
        let mut cast = Vec::new();
        if let Some(emb) = show.embedded {
            for s in emb.seasons {
                if let (Some(num), Some(url)) = (
                    s.number,
                    s.image.and_then(|img| img.original.or(img.medium)),
                ) {
                    season_posters.insert(num, url);
                }
            }
            for c in emb.cast.into_iter().take(24) {
                cast.push(TvMazeCastMember {
                    name: c.person.name,
                    role: c.character.map(|ch| ch.name),
                    person_type: "Actor".to_string(),
                    image_url: c.person.image.and_then(|img| img.medium.or(img.original)),
                });
            }
        }
        let premiered_year = show
            .premiered
            .and_then(|d| d.get(0..4)?.parse::<i32>().ok());
        let overview = show.summary.map(|s| strip_html(&s)).filter(|s| !s.is_empty());
        let studio = show
            .web_channel
            .or(show.network)
            .map(|n| n.name);

        Some(TvMazeShowMetadata {
            name: show.name,
            overview,
            premiered_year,
            rating: show.rating.and_then(|r| r.average),
            genres: show.genres,
            studio,
            poster_url,
            season_posters,
            cast,
        })
    }

    async fn read_bounded_image(mut resp: reqwest::Response) -> Option<Vec<u8>> {
        const MAX_IMAGE_BYTES: usize = 15 * 1024 * 1024;
        if !resp.status().is_success() {
            return None;
        }
        if resp
            .content_length()
            .is_some_and(|n| n as usize > MAX_IMAGE_BYTES)
        {
            return None;
        }
        let mut out = Vec::new();
        while let Ok(Some(chunk)) = resp.chunk().await {
            if out.len().saturating_add(chunk.len()) > MAX_IMAGE_BYTES {
                return None;
            }
            out.extend_from_slice(&chunk);
        }
        if out.len() < 128 {
            return None;
        }
        Some(out)
    }

    pub async fn download_image(&self, url: &str) -> Option<Vec<u8>> {
        let resp = self.client.get(url).send().await.ok()?;
        Self::read_bounded_image(resp).await
    }

    /// Downloads a remote image with redirects disabled and DNS pinned to a pre-validated
    /// public `SocketAddr` (preventing HTTP redirect SSRF and DNS rebinding).
    pub async fn download_image_pinned(
        url: &str,
        host: &str,
        addr: std::net::SocketAddr,
    ) -> Option<Vec<u8>> {
        let client = Client::builder()
            .user_agent("Jellyfin-Rust/0.1.0")
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .resolve(host, addr)
            .build()
            .ok()?;
        let resp = client.get(url).send().await.ok()?;
        Self::read_bounded_image(resp).await
    }
}

fn strip_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}
