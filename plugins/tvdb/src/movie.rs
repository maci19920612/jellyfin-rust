//! Movies (port of upstream's TvdbMovieProvider).

use jf_plugin_sdk::*;

use crate::client::TvdbError;
use crate::lang::LanguagePrefs;
use crate::model::MovieExtended;
use crate::plugin::Runtime;
use crate::series::{country_name, find_by_name, find_by_remote_id, official_rating, rank_results, search_by_name};
use crate::util::*;

pub async fn find_movie_id(rt: &Runtime, lookup: &Lookup) -> Result<Option<i64>, TvdbError> {
    if let Some(id) = tvdb_id(&lookup.provider_ids) {
        return Ok(Some(id));
    }
    if let Some(id) = find_by_remote_id(rt, &lookup.provider_ids, |r| r.movie.as_ref().map(|m| m.id)).await? {
        return Ok(Some(id));
    }
    find_by_name(rt, lookup, "movie").await
}

pub async fn search(rt: &Runtime, params: &SearchParams) -> Result<Vec<RemoteSearchResult>, TvdbError> {
    let lookup = Lookup { name: params.name.clone(), year: params.year, provider_ids: params.provider_ids.clone(), ..Default::default() };
    if tvdb_id(&lookup.provider_ids).is_some() || ["Imdb", "Zap2It", "Tmdb"].iter().any(|k| lookup.provider_ids.contains_key(*k)) {
        let Some(id) = find_movie_id(rt, &lookup).await? else { return Ok(Vec::new()) };
        let m = rt.tvdb.movie_extended(id).await?;
        let meta = map_movie(rt, &m, None);
        return Ok(vec![RemoteSearchResult {
            name: meta.name.clone().unwrap_or_else(|| m.name.clone()),
            production_year: meta.production_year,
            premiere_date: meta.premiere_date.clone(),
            overview: meta.overview.clone(),
            image_url: valid_image_url(m.image.as_deref()),
            provider_ids: meta.provider_ids,
        }]);
    }
    let (name, parsed_year) = split_year(&params.name);
    let results = search_by_name(rt, &name, "movie").await?;
    Ok(rank_results(rt, results, &name, params.year.or(parsed_year)).into_iter().map(|(_, r)| r).collect())
}

pub async fn metadata(rt: &Runtime, lookup: &Lookup) -> Result<Option<ItemMetadata>, TvdbError> {
    let Some(id) = find_movie_id(rt, lookup).await? else { return Ok(None) };
    let m = match rt.tvdb.movie_extended(id).await {
        Ok(m) => m,
        Err(TvdbError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let country = if rt.settings.include_original_country_in_tags {
        country_name(rt, m.original_country.as_deref()).await
    } else {
        None
    };
    let mut meta = map_movie(rt, &m, country);
    meta.official_rating = official_rating(rt, &m.content_ratings).await;
    Ok(Some(meta))
}

pub fn map_movie(rt: &Runtime, m: &MovieExtended, country: Option<String>) -> ItemMetadata {
    let prefs = LanguagePrefs::new(&rt.language, &rt.settings.fallback_languages, false);
    let name = prefs
        .name(m.translations.as_ref(), None)
        .or_else(|| (rt.settings.fallback_to_original_language && !m.name.trim().is_empty()).then(|| m.name.clone()));
    let mut ids = ProviderIds::new();
    ids.insert("Tvdb".into(), m.id.to_string());
    if let Some(slug) = m.slug.clone().filter(|s| !s.is_empty()) {
        ids.insert("TvdbSlug".into(), slug);
    }
    add_remote_ids(&mut ids, &m.remote_ids);
    let collections: Vec<String> = m.lists.iter().filter(|l| l.is_official && l.id > 0).map(|l| l.id.to_string()).collect();
    if !collections.is_empty() {
        ids.insert("TvdbCollection".into(), collections.join(";"));
    }
    let released = date(m.first_release.as_ref().and_then(|r| r.date.as_deref()));
    let kinds = [PersonKind::Actor, PersonKind::Director, PersonKind::Writer, PersonKind::Producer];
    ItemMetadata {
        name,
        original_title: rt.settings.original_title.then(|| m.name.clone()).filter(|n| !n.trim().is_empty()),
        overview: prefs.overview(m.translations.as_ref(), None),
        production_year: year_of(released.as_deref()).or_else(|| year_of(m.year.as_deref())),
        premiere_date: released,
        runtime_ticks: m.runtime.filter(|r| *r > 0).map(|r| r * 600_000_000),
        genres: m.genres.iter().map(|g| g.name.clone()).filter(|g| !g.is_empty()).collect(),
        studios: m.companies.as_ref().map(|c| c.studio.iter().map(|s| s.name.clone()).filter(|s| !s.is_empty()).collect()).unwrap_or_default(),
        tags: country.into_iter().collect(),
        people: m.characters.iter().filter_map(|c| crate::people::person(c, &kinds)).collect(),
        provider_ids: ids,
        ..Default::default()
    }
}
