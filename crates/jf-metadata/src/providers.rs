use std::collections::HashMap;

use reqwest::Client;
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
            client: Client::new(),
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
        let client = Client::builder()
            .user_agent("JellyfinRust/0.1 (https://github.com/jellyfin/jellyfin)")
            .build()
            .unwrap_or_else(|_| Client::new());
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
