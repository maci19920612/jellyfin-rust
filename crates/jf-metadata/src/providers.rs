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

/// Built-in public TheMovieDb API key shipped by upstream Jellyfin
/// (`MediaBrowser.Providers/Plugins/Tmdb/TmdbUtils.cs`).
pub const JELLYFIN_DEFAULT_TMDB_API_KEY: &str = "4219e299c89411838049ab0dab19ebd5";

#[derive(Debug, Clone)]
pub struct TmdbMediaMetadata {
    pub name: String,
    pub overview: Option<String>,
    pub production_year: Option<i32>,
    pub rating: Option<f64>,
    pub genres: Vec<String>,
    pub studios: Vec<String>,
    pub poster_url: Option<String>,
    pub backdrop_url: Option<String>,
    pub season_posters: HashMap<i32, String>,
    pub cast: Vec<TvMazeCastMember>,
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
    backdrop_path: Option<String>,
    vote_average: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct TmdbNamed {
    name: String,
}

#[derive(Debug, Deserialize)]
struct TmdbSeasonEntry {
    season_number: Option<i32>,
    poster_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TmdbCastEntry {
    name: String,
    character: Option<String>,
    profile_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TmdbCredits {
    #[serde(default)]
    cast: Vec<TmdbCastEntry>,
}

#[derive(Debug, Deserialize)]
struct TmdbFindResponse {
    #[serde(default)]
    movie_results: Vec<TmdbEntry>,
    #[serde(default)]
    tv_results: Vec<TmdbEntry>,
}

#[derive(Debug, Deserialize)]
struct TmdbMovieDetail {
    title: Option<String>,
    overview: Option<String>,
    release_date: Option<String>,
    vote_average: Option<f64>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    #[serde(default)]
    genres: Vec<TmdbNamed>,
    #[serde(default)]
    production_companies: Vec<TmdbNamed>,
    credits: Option<TmdbCredits>,
}

#[derive(Debug, Deserialize)]
struct TmdbSeriesDetail {
    name: Option<String>,
    overview: Option<String>,
    first_air_date: Option<String>,
    vote_average: Option<f64>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    #[serde(default)]
    genres: Vec<TmdbNamed>,
    #[serde(default)]
    networks: Vec<TmdbNamed>,
    #[serde(default)]
    production_companies: Vec<TmdbNamed>,
    #[serde(default)]
    seasons: Vec<TmdbSeasonEntry>,
    credits: Option<TmdbCredits>,
}

/// Normalizes a media title or folder name for remote TMDB/TVMaze search,
/// stripping bracketed tags, release tokens, and extracting an optional year.
pub fn clean_search_query(raw: &str) -> (String, Option<i32>) {
    // Remove [...] blocks
    let mut no_brackets = String::with_capacity(raw.len());
    let mut depth = 0usize;
    for ch in raw.chars() {
        match ch {
            '[' => depth += 1,
            ']' if depth > 0 => depth -= 1,
            _ if depth == 0 => no_brackets.push(ch),
            _ => {}
        }
    }

    // Extract (YYYY) year if present and strip parentheses around years
    let mut extracted_year: Option<i32> = None;
    let mut cleaned = String::with_capacity(no_brackets.len());
    let chars: Vec<char> = no_brackets.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '('
            && i + 5 < chars.len()
            && chars[i + 5] == ')'
            && chars[i + 1..i + 5].iter().all(|c| c.is_ascii_digit())
        {
            let y_str: String = chars[i + 1..i + 5].iter().collect();
            if let Ok(y) = y_str.parse::<i32>()
                && (1900..=2099).contains(&y)
            {
                extracted_year = Some(y);
                i += 6;
                continue;
            }
        }
        let ch = chars[i];
        if ch == '.' || ch == '_' {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
        i += 1;
    }

    // Drop trailing release/season noise tokens (e.g. S01, 1080p, WEB-DL, BluRay, x264)
    let mut kept = Vec::new();
    for tok in cleaned.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        let is_season_tok = (lower.starts_with('s')
            && lower.len() >= 2
            && lower[1..].chars().all(|c| c.is_ascii_digit()))
            || lower == "season";
        let is_release_tok = matches!(
            lower.as_str(),
            "480p"
                | "576p"
                | "720p"
                | "1080p"
                | "2160p"
                | "4k"
                | "uhd"
                | "hdr"
                | "hdr10"
                | "dv"
                | "web"
                | "web-dl"
                | "webdl"
                | "webrip"
                | "bluray"
                | "bdrip"
                | "brrip"
                | "dvdrip"
                | "hdrip"
                | "hdtv"
                | "x264"
                | "x265"
                | "h264"
                | "h265"
                | "hevc"
                | "av1"
                | "aac"
                | "ac3"
                | "dts"
                | "ddp5"
                | "amzn"
                | "nf"
                | "remux"
                | "repack"
                | "proper"
                | "extended"
                | "unrated"
                | "complete"
        );
        if (is_season_tok || is_release_tok) && !kept.is_empty() {
            break;
        }
        if !kept.is_empty()
            && tok.len() == 4
            && tok.chars().all(|c| c.is_ascii_digit())
            && let Ok(y) = tok.parse::<i32>()
            && (1900..=2099).contains(&y)
        {
            if extracted_year.is_none() {
                extracted_year = Some(y);
            }
            break;
        }
        kept.push(tok);
    }

    let final_query = kept.join(" ").trim().to_string();
    if final_query.is_empty() {
        (raw.trim().to_string(), extracted_year)
    } else {
        (final_query, extracted_year)
    }
}

fn tmdb_poster_url(path: Option<String>) -> Option<String> {
    path.filter(|p| !p.is_empty())
        .map(|p| format!("https://image.tmdb.org/t/p/w500{p}"))
}

fn tmdb_backdrop_url(path: Option<String>) -> Option<String> {
    path.filter(|p| !p.is_empty())
        .map(|p| format!("https://image.tmdb.org/t/p/w780{p}"))
}

fn tmdb_parse_year(date: Option<&str>) -> Option<i32> {
    date.and_then(|d| d.get(0..4)?.parse::<i32>().ok())
}

fn tmdb_map_cast(credits: Option<TmdbCredits>) -> Vec<TvMazeCastMember> {
    credits
        .map(|c| {
            c.cast
                .into_iter()
                .take(24)
                .map(|m| TvMazeCastMember {
                    name: m.name,
                    role: m.character.filter(|s| !s.is_empty()),
                    person_type: "Actor".to_string(),
                    image_url: tmdb_poster_url(m.profile_path),
                })
                .collect()
        })
        .unwrap_or_default()
}

impl TmdbProvider {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            client: shared_http_client(),
            api_key: api_key.into(),
        }
    }

    /// Uses the user-configured TMDB API key when present and non-empty,
    /// otherwise falls back to upstream Jellyfin's built-in TMDB API key.
    pub fn with_optional_key(api_key: Option<&str>) -> Self {
        let key = api_key
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .unwrap_or(JELLYFIN_DEFAULT_TMDB_API_KEY);
        Self::new(key)
    }

    pub async fn search_movie(
        &self,
        query: &str,
        year: Option<i32>,
    ) -> Result<Vec<RemoteSearchResult>, reqwest::Error> {
        let (clean_q, parsed_year) = clean_search_query(query);
        let eff_year = year.or(parsed_year);
        let mut results = self.search_movie_raw(&clean_q, eff_year).await?;
        if results.is_empty() && eff_year.is_some() {
            results = self.search_movie_raw(&clean_q, None).await?;
        }
        Ok(results.into_iter().map(map_tmdb_entry).collect())
    }

    async fn search_movie_raw(
        &self,
        query: &str,
        year: Option<i32>,
    ) -> Result<Vec<TmdbEntry>, reqwest::Error> {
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
        Ok(resp.results)
    }

    pub async fn search_series(
        &self,
        query: &str,
        year: Option<i32>,
    ) -> Result<Vec<RemoteSearchResult>, reqwest::Error> {
        let (clean_q, parsed_year) = clean_search_query(query);
        let eff_year = year.or(parsed_year);
        let mut results = self.search_series_raw(&clean_q, eff_year).await?;
        if results.is_empty() && eff_year.is_some() {
            results = self.search_series_raw(&clean_q, None).await?;
        }
        Ok(results.into_iter().map(map_tmdb_entry).collect())
    }

    async fn search_series_raw(
        &self,
        query: &str,
        year: Option<i32>,
    ) -> Result<Vec<TmdbEntry>, reqwest::Error> {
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
        Ok(resp.results)
    }

    pub async fn fetch_movie_by_id(&self, id: u64) -> Option<TmdbMediaMetadata> {
        let resp = self
            .client
            .get(format!("https://api.themoviedb.org/3/movie/{id}"))
            .query(&[
                ("api_key", self.api_key.as_str()),
                ("append_to_response", "credits"),
            ])
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let detail: TmdbMovieDetail = resp.json().await.ok()?;
        Some(TmdbMediaMetadata {
            name: detail.title.unwrap_or_default(),
            overview: detail.overview.filter(|s| !s.is_empty()),
            production_year: tmdb_parse_year(detail.release_date.as_deref()),
            rating: detail.vote_average.filter(|&r| r > 0.0),
            genres: detail.genres.into_iter().map(|g| g.name).collect(),
            studios: detail
                .production_companies
                .into_iter()
                .take(4)
                .map(|c| c.name)
                .collect(),
            poster_url: tmdb_poster_url(detail.poster_path),
            backdrop_url: tmdb_backdrop_url(detail.backdrop_path),
            season_posters: HashMap::new(),
            cast: tmdb_map_cast(detail.credits),
        })
    }

    pub async fn fetch_series_by_id(&self, id: u64) -> Option<TmdbMediaMetadata> {
        let resp = self
            .client
            .get(format!("https://api.themoviedb.org/3/tv/{id}"))
            .query(&[
                ("api_key", self.api_key.as_str()),
                ("append_to_response", "credits"),
            ])
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let detail: TmdbSeriesDetail = resp.json().await.ok()?;
        let mut season_posters = HashMap::new();
        for s in detail.seasons {
            if let (Some(num), Some(url)) = (s.season_number, tmdb_poster_url(s.poster_path)) {
                season_posters.insert(num, url);
            }
        }
        let studios: Vec<String> = if !detail.networks.is_empty() {
            detail.networks.into_iter().take(4).map(|n| n.name).collect()
        } else {
            detail
                .production_companies
                .into_iter()
                .take(4)
                .map(|c| c.name)
                .collect()
        };
        Some(TmdbMediaMetadata {
            name: detail.name.unwrap_or_default(),
            overview: detail.overview.filter(|s| !s.is_empty()),
            production_year: tmdb_parse_year(detail.first_air_date.as_deref()),
            rating: detail.vote_average.filter(|&r| r > 0.0),
            genres: detail.genres.into_iter().map(|g| g.name).collect(),
            studios,
            poster_url: tmdb_poster_url(detail.poster_path),
            backdrop_url: tmdb_backdrop_url(detail.backdrop_path),
            season_posters,
            cast: tmdb_map_cast(detail.credits),
        })
    }

    async fn find_by_imdb_id(&self, imdb_id: &str, is_series: bool) -> Option<u64> {
        let resp = self
            .client
            .get(format!("https://api.themoviedb.org/3/find/{imdb_id}"))
            .query(&[
                ("api_key", self.api_key.as_str()),
                ("external_source", "imdb_id"),
            ])
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let found: TmdbFindResponse = resp.json().await.ok()?;
        if is_series {
            found.tv_results.first().map(|e| e.id)
        } else {
            found.movie_results.first().map(|e| e.id)
        }
    }

    pub async fn fetch_movie_with_hint(
        &self,
        title: &str,
        year: Option<i32>,
        path_hint: Option<&str>,
    ) -> Option<TmdbMediaMetadata> {
        let mut ids = path_hint.map(jf_naming::parse_provider_ids).unwrap_or_default();
        if ids.is_empty() {
            ids = jf_naming::parse_provider_ids(title);
        }
        if let Some(tmdb_id) = ids.get("Tmdb").and_then(|s| s.parse::<u64>().ok())
            && let Some(meta) = self.fetch_movie_by_id(tmdb_id).await
        {
            return Some(meta);
        }
        if let Some(imdb_id) = ids.get("Imdb")
            && let Some(tmdb_id) = self.find_by_imdb_id(imdb_id, false).await
            && let Some(meta) = self.fetch_movie_by_id(tmdb_id).await
        {
            return Some(meta);
        }
        self.fetch_movie(title, year).await
    }

    pub async fn fetch_series_with_hint(
        &self,
        title: &str,
        year: Option<i32>,
        path_hint: Option<&str>,
    ) -> Option<TmdbMediaMetadata> {
        let mut ids = path_hint.map(jf_naming::parse_provider_ids).unwrap_or_default();
        if ids.is_empty() {
            ids = jf_naming::parse_provider_ids(title);
        }
        if let Some(tmdb_id) = ids.get("Tmdb").and_then(|s| s.parse::<u64>().ok())
            && let Some(meta) = self.fetch_series_by_id(tmdb_id).await
        {
            return Some(meta);
        }
        if let Some(imdb_id) = ids.get("Imdb")
            && let Some(tmdb_id) = self.find_by_imdb_id(imdb_id, true).await
            && let Some(meta) = self.fetch_series_by_id(tmdb_id).await
        {
            return Some(meta);
        }
        self.fetch_series(title, year).await
    }

    pub async fn fetch_movie(&self, title: &str, year: Option<i32>) -> Option<TmdbMediaMetadata> {
        let (clean_q, parsed_year) = clean_search_query(title);
        let eff_year = year.or(parsed_year);
        let mut hits = self.search_movie_raw(&clean_q, eff_year).await.ok()?;
        if hits.is_empty() && eff_year.is_some() {
            hits = self.search_movie_raw(&clean_q, None).await.ok()?;
        }
        let first = hits.into_iter().next()?;
        let id = first.id;

        if let Ok(resp) = self
            .client
            .get(format!("https://api.themoviedb.org/3/movie/{id}"))
            .query(&[
                ("api_key", self.api_key.as_str()),
                ("append_to_response", "credits"),
            ])
            .send()
            .await
            && resp.status().is_success()
            && let Ok(detail) = resp.json::<TmdbMovieDetail>().await
        {
            return Some(TmdbMediaMetadata {
                name: detail.title.or(first.title).unwrap_or(clean_q),
                overview: detail.overview.filter(|s| !s.is_empty()),
                production_year: tmdb_parse_year(detail.release_date.as_deref()),
                rating: detail.vote_average.filter(|&r| r > 0.0),
                genres: detail.genres.into_iter().map(|g| g.name).collect(),
                studios: detail
                    .production_companies
                    .into_iter()
                    .take(4)
                    .map(|c| c.name)
                    .collect(),
                poster_url: tmdb_poster_url(detail.poster_path.or(first.poster_path)),
                backdrop_url: tmdb_backdrop_url(detail.backdrop_path.or(first.backdrop_path)),
                season_posters: HashMap::new(),
                cast: tmdb_map_cast(detail.credits),
            });
        }

        Some(TmdbMediaMetadata {
            name: first.title.unwrap_or(clean_q),
            overview: first.overview.filter(|s| !s.is_empty()),
            production_year: tmdb_parse_year(first.release_date.as_deref()),
            rating: first.vote_average.filter(|&r| r > 0.0),
            genres: Vec::new(),
            studios: Vec::new(),
            poster_url: tmdb_poster_url(first.poster_path),
            backdrop_url: tmdb_backdrop_url(first.backdrop_path),
            season_posters: HashMap::new(),
            cast: Vec::new(),
        })
    }

    pub async fn fetch_series(&self, title: &str, year: Option<i32>) -> Option<TmdbMediaMetadata> {
        let (clean_q, parsed_year) = clean_search_query(title);
        let eff_year = year.or(parsed_year);
        let mut hits = self.search_series_raw(&clean_q, eff_year).await.ok()?;
        if hits.is_empty() && eff_year.is_some() {
            hits = self.search_series_raw(&clean_q, None).await.ok()?;
        }
        let first = hits.into_iter().next()?;
        let id = first.id;

        if let Ok(resp) = self
            .client
            .get(format!("https://api.themoviedb.org/3/tv/{id}"))
            .query(&[
                ("api_key", self.api_key.as_str()),
                ("append_to_response", "credits"),
            ])
            .send()
            .await
            && resp.status().is_success()
            && let Ok(detail) = resp.json::<TmdbSeriesDetail>().await
        {
            let mut season_posters = HashMap::new();
            for s in detail.seasons {
                if let (Some(num), Some(url)) = (s.season_number, tmdb_poster_url(s.poster_path)) {
                    season_posters.insert(num, url);
                }
            }
            let studios: Vec<String> = if !detail.networks.is_empty() {
                detail.networks.into_iter().take(4).map(|n| n.name).collect()
            } else {
                detail
                    .production_companies
                    .into_iter()
                    .take(4)
                    .map(|c| c.name)
                    .collect()
            };
            return Some(TmdbMediaMetadata {
                name: detail.name.or(first.name).unwrap_or(clean_q),
                overview: detail.overview.filter(|s| !s.is_empty()),
                production_year: tmdb_parse_year(detail.first_air_date.as_deref()),
                rating: detail.vote_average.filter(|&r| r > 0.0),
                genres: detail.genres.into_iter().map(|g| g.name).collect(),
                studios,
                poster_url: tmdb_poster_url(detail.poster_path.or(first.poster_path)),
                backdrop_url: tmdb_backdrop_url(detail.backdrop_path.or(first.backdrop_path)),
                season_posters,
                cast: tmdb_map_cast(detail.credits),
            });
        }

        Some(TmdbMediaMetadata {
            name: first.name.unwrap_or(clean_q),
            overview: first.overview.filter(|s| !s.is_empty()),
            production_year: tmdb_parse_year(first.first_air_date.as_deref()),
            rating: first.vote_average.filter(|&r| r > 0.0),
            genres: Vec::new(),
            studios: Vec::new(),
            poster_url: tmdb_poster_url(first.poster_path),
            backdrop_url: tmdb_backdrop_url(first.backdrop_path),
            season_posters: HashMap::new(),
            cast: Vec::new(),
        })
    }

    pub async fn download_image(&self, url: &str) -> Option<Vec<u8>> {
        let resp = self.client.get(url).send().await.ok()?;
        TvMazeProvider::read_bounded_image(resp).await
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
        let (clean_name, _) = clean_search_query(series_name);
        let resp = self
            .client
            .get("https://api.tvmaze.com/singlesearch/shows")
            .query(&[
                ("q", clean_name.as_str()),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_search_query_strips_year_and_release_tags() {
        assert_eq!(
            clean_search_query("The Matrix (1999)"),
            ("The Matrix".to_string(), Some(1999))
        );
        assert_eq!(
            clean_search_query("Cyberpunk.Edgerunners.S01.1080p.WEB-DL.x264"),
            ("Cyberpunk Edgerunners".to_string(), None)
        );
        assert_eq!(
            clean_search_query("[SubGroup] Arcane 2021 1080p"),
            ("Arcane".to_string(), Some(2021))
        );
        assert_eq!(
            clean_search_query("2001 A Space Odyssey (1968)"),
            ("2001 A Space Odyssey".to_string(), Some(1968))
        );
    }
}
