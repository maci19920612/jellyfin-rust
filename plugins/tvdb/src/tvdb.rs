//! TheTVDB client behind the cache: searches are kept for `cacheDurationInHours`, records for
//! `cacheDurationInDays`.

use std::time::Duration;

use crate::cache::Cache;
use crate::client::{TvdbClient, TvdbError};
use crate::model::*;

pub struct Tvdb {
    pub client: TvdbClient,
    pub cache: Cache,
    pub search_ttl: Duration,
    pub record_ttl: Duration,
}

impl Tvdb {
    pub fn new(client: TvdbClient, cache: Cache, search_ttl: Duration, record_ttl: Duration) -> Self {
        Tvdb { client, cache, search_ttl, record_ttl }
    }

    /// Up to five matches of `kind` (`series`, `movie`, `person`).
    pub async fn search(&self, query: &str, kind: &str) -> Result<Vec<SearchResult>, TvdbError> {
        let key = format!("search/{kind}/{query}");
        self.cache.get_or_fetch(&key, self.search_ttl, self.client.search(query, kind, 5)).await
    }

    pub async fn search_remote_id(&self, id: &str) -> Result<Vec<RemoteIdResult>, TvdbError> {
        let key = format!("remoteid/{id}");
        self.cache.get_or_fetch(&key, self.search_ttl, self.client.search_remote_id(id)).await
    }

    pub async fn series_extended(&self, id: i64, meta: Option<&str>, short: bool) -> Result<SeriesExtended, TvdbError> {
        let key = format!("series/{id}/extended/{}/{short}", meta.unwrap_or(""));
        self.cache.get_or_fetch(&key, self.record_ttl, self.client.series_extended(id, meta, short)).await
    }

    pub async fn series_episodes(
        &self,
        id: i64,
        season_type: &str,
        season: Option<i32>,
        episode: Option<i32>,
        air_date: Option<&str>,
    ) -> Result<SeriesEpisodes, TvdbError> {
        let key = format!("series/{id}/episodes/{season_type}/{season:?}/{episode:?}/{air_date:?}");
        let fetch = self.client.series_episodes(id, season_type, season, episode, air_date);
        self.cache.get_or_fetch(&key, self.search_ttl, fetch).await
    }

    pub async fn series_episodes_in(&self, id: i64, season_type: &str, lang: &str) -> Result<SeriesEpisodes, TvdbError> {
        let key = format!("series/{id}/episodes/{season_type}/{lang}");
        let fetch = self.client.series_episodes_in(id, season_type, lang);
        self.cache.get_or_fetch(&key, self.search_ttl, fetch).await
    }

    pub async fn season_extended(&self, id: i64) -> Result<SeasonExtended, TvdbError> {
        self.cache.get_or_fetch(&format!("season/{id}"), self.record_ttl, self.client.season_extended(id)).await
    }

    pub async fn episode_extended(&self, id: i64) -> Result<EpisodeExtended, TvdbError> {
        self.cache.get_or_fetch(&format!("episode/{id}"), self.record_ttl, self.client.episode_extended(id)).await
    }

    pub async fn movie_extended(&self, id: i64) -> Result<MovieExtended, TvdbError> {
        self.cache.get_or_fetch(&format!("movie/{id}"), self.record_ttl, self.client.movie_extended(id)).await
    }

    pub async fn people_extended(&self, id: i64) -> Result<PeopleExtended, TvdbError> {
        self.cache.get_or_fetch(&format!("people/{id}"), self.record_ttl, self.client.people_extended(id)).await
    }

    pub async fn series_artworks(&self, id: i64, lang: Option<&str>, kind: Option<i64>) -> Result<SeriesExtended, TvdbError> {
        let key = format!("series/{id}/artworks/{lang:?}/{kind:?}");
        self.cache.get_or_fetch(&key, self.record_ttl, self.client.series_artworks(id, lang, kind)).await
    }

    pub async fn artwork_types(&self) -> Result<Vec<ArtworkType>, TvdbError> {
        self.cache.get_or_fetch("artwork/types", self.record_ttl, self.client.artwork_types()).await
    }

    pub async fn languages(&self) -> Result<Vec<Language>, TvdbError> {
        self.cache.get_or_fetch("languages", self.record_ttl, self.client.languages()).await
    }

    pub async fn countries(&self) -> Result<Vec<Country>, TvdbError> {
        self.cache.get_or_fetch("countries", self.record_ttl, self.client.countries()).await
    }
}
