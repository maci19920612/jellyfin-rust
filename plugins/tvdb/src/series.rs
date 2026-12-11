//! Series: search, identification and metadata (port of upstream's TvdbSeriesProvider).

use jf_plugin_sdk::*;

use crate::client::TvdbError;
use crate::lang::LanguagePrefs;
use crate::model::{SearchResult, SeriesExtended};
use crate::plugin::Runtime;
use crate::util::*;

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// Searches by name, then by the name's comparable form when nothing matched.
pub async fn search_by_name(rt: &Runtime, name: &str, kind: &str) -> Result<Vec<SearchResult>, TvdbError> {
    let found = rt.tvdb.search(name, kind).await?;
    let comparable = comparable_name(name);
    if !found.is_empty() || comparable.eq_ignore_ascii_case(name) || comparable.is_empty() {
        return Ok(found);
    }
    rt.tvdb.search(&comparable, kind).await
}

/// Search results as the server shows them, best matches first: titles equal to the name, then
/// containing it, then of the right year, then loosely containing it. With a year, results more
/// than a year off are dropped.
pub fn rank_results(rt: &Runtime, results: Vec<SearchResult>, name: &str, year: Option<i32>) -> Vec<(SearchResult, RemoteSearchResult)> {
    let language = crate::lang::tvdb_language(&rt.language).unwrap_or_else(|| "eng".into());
    let comparable = comparable_name(name);
    let mut out: Vec<(usize, Vec<String>, SearchResult, RemoteSearchResult)> = results
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let title = r.translations.get(&language).cloned().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| r.name.clone());
            // The record's own name counts too, so a search by the original title matches it.
            let mut titles = vec![title.clone(), r.name.clone()];
            titles.extend(r.aliases.iter().cloned());
            let mut ids = ProviderIds::new();
            ids.insert("Tvdb".into(), r.tvdb_id.clone());
            if let Some(slug) = r.slug.clone().filter(|s| !s.is_empty()) {
                ids.insert("TvdbSlug".into(), slug);
            }
            add_remote_ids(&mut ids, &r.remote_ids);
            let first_aired = date(r.first_air_time.as_deref());
            let remote = RemoteSearchResult {
                name: title,
                production_year: year_of(first_aired.as_deref()).or_else(|| year_of(r.year.as_deref())),
                premiere_date: first_aired,
                overview: r.overviews.get(&language).cloned().or_else(|| r.overview.clone()),
                image_url: valid_image_url(r.image_url.as_deref()).or_else(|| valid_image_url(r.thumbnail.as_deref())),
                provider_ids: ids,
            };
            (i, titles, r, remote)
        })
        .filter(|(_, _, _, remote)| match (year, remote.production_year) {
            (Some(want), Some(got)) => (want - got).abs() <= 1,
            _ => true,
        })
        .collect();
    out.sort_by_key(|(i, titles, _, remote)| {
        (
            !titles.iter().any(|t| t.eq_ignore_ascii_case(name)),
            !titles.iter().any(|t| t.to_lowercase().contains(&name.to_lowercase())),
            !(year.is_some() && remote.production_year == year),
            !titles.iter().any(|t| comparable_name(t).contains(&comparable)),
            *i,
        )
    });
    out.into_iter().map(|(_, _, r, remote)| (r, remote)).collect()
}

/// The TheTVDB id behind the item's IMDb, Zap2It or TheMovieDb id (in that order), through
/// TheTVDB's remote id search; `pick` takes the id of the right kind from an answer.
pub async fn find_by_remote_id(
    rt: &Runtime,
    ids: &ProviderIds,
    pick: fn(&crate::model::RemoteIdResult) -> Option<i64>,
) -> Result<Option<i64>, TvdbError> {
    for key in ["Imdb", "Zap2It", "Tmdb"] {
        if let Some(remote) = ids.get(key).filter(|v| !v.is_empty()) {
            match rt.tvdb.search_remote_id(remote).await {
                Ok(found) => {
                    if let Some(id) = found.iter().find_map(pick).filter(|id| *id > 0) {
                        return Ok(Some(id));
                    }
                }
                Err(TvdbError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(None)
}

/// The id of the best name match of `kind` (`series`, `movie`).
pub async fn find_by_name(rt: &Runtime, lookup: &Lookup, kind: &str) -> Result<Option<i64>, TvdbError> {
    let (name, parsed_year) = split_year(&lookup.name);
    if name.is_empty() {
        return Ok(None);
    }
    let results = search_by_name(rt, &name, kind).await?;
    let ranked = rank_results(rt, results, &name, lookup.year.or(parsed_year));
    Ok(ranked.first().and_then(|(r, _)| r.tvdb_id.parse().ok()))
}

/// The series' TheTVDB id: from its ids, from its IMDb, Zap2It or TheMovieDb id, or the best
/// name match.
pub async fn find_series_id(rt: &Runtime, lookup: &Lookup) -> Result<Option<i64>, TvdbError> {
    if let Some(id) = tvdb_id(&lookup.provider_ids) {
        return Ok(Some(id));
    }
    if let Some(id) = find_by_remote_id(rt, &lookup.provider_ids, |r| r.series.as_ref().map(|s| s.id)).await? {
        return Ok(Some(id));
    }
    find_by_name(rt, lookup, "series").await
}

pub async fn search(rt: &Runtime, params: &SearchParams) -> Result<Vec<RemoteSearchResult>, TvdbError> {
    let lookup = Lookup { name: params.name.clone(), year: params.year, provider_ids: params.provider_ids.clone(), ..Default::default() };
    if tvdb_id(&lookup.provider_ids).is_some() || ["Imdb", "Zap2It", "Tmdb"].iter().any(|k| lookup.provider_ids.contains_key(*k)) {
        let Some(id) = find_series_id(rt, &lookup).await? else { return Ok(Vec::new()) };
        let s = rt.tvdb.series_extended(id, Some("translations"), false).await?;
        let meta = map_series(rt, &s, None);
        return Ok(vec![RemoteSearchResult {
            name: meta.name.clone().unwrap_or_else(|| s.name.clone()),
            production_year: meta.production_year,
            premiere_date: meta.premiere_date.clone(),
            overview: meta.overview.clone(),
            image_url: valid_image_url(s.image.as_deref()),
            provider_ids: meta.provider_ids,
        }]);
    }
    let (name, parsed_year) = split_year(&params.name);
    let results = search_by_name(rt, &name, "series").await?;
    Ok(rank_results(rt, results, &name, params.year.or(parsed_year)).into_iter().map(|(_, r)| r).collect())
}

pub async fn metadata(rt: &Runtime, lookup: &Lookup) -> Result<Option<ItemMetadata>, TvdbError> {
    let Some(id) = find_series_id(rt, lookup).await? else { return Ok(None) };
    let s = match rt.tvdb.series_extended(id, Some("translations"), false).await {
        Ok(s) => s,
        Err(TvdbError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let country = if rt.settings.include_original_country_in_tags {
        country_name(rt, s.original_country.as_deref()).await
    } else {
        None
    };
    let mut meta = map_series(rt, &s, country);
    meta.official_rating = official_rating(rt, &s.content_ratings).await;
    Ok(Some(meta))
}

/// The country's name from TheTVDB's country list.
pub async fn country_name(rt: &Runtime, id: Option<&str>) -> Option<String> {
    let id = id.filter(|c| !c.trim().is_empty())?;
    let countries = rt.tvdb.countries().await.ok()?;
    countries.into_iter().find(|c| c.id.eq_ignore_ascii_case(id)).and_then(|c| c.name)
}

/// The rating for the server's metadata country, else the US one (upstream's choice).
pub async fn official_rating(rt: &Runtime, ratings: &[crate::model::ContentRating]) -> Option<String> {
    let wanted = if rt.country.is_empty() {
        None
    } else {
        match rt.tvdb.countries().await {
            Ok(countries) => countries
                .into_iter()
                .find(|c| c.short_code.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(&rt.country)) || c.id.eq_ignore_ascii_case(&rt.country))
                .map(|c| c.id),
            Err(_) => None,
        }
    };
    let by = |country: &str| ratings.iter().find(|r| r.country.eq_ignore_ascii_case(country)).map(|r| r.name.clone());
    wanted.as_deref().and_then(by).or_else(|| by("usa")).filter(|r| !r.is_empty())
}

/// TheTVDB's series record as provider metadata. `country` is the original country's name, for
/// the tag.
pub fn map_series(rt: &Runtime, s: &SeriesExtended, country: Option<String>) -> ItemMetadata {
    let prefs = LanguagePrefs::new(&rt.language, &rt.settings.fallback_languages, rt.settings.fallback_to_original_language);
    let original = s.original_language.as_deref();
    let fallback = |text: &str| (rt.settings.fallback_to_original_language && !text.trim().is_empty()).then(|| text.to_owned());
    let name = prefs.name(s.translations.as_ref(), original).or_else(|| fallback(&s.name));
    let overview = prefs
        .overview(s.translations.as_ref(), original)
        .or_else(|| s.overview.as_deref().and_then(fallback));

    let mut ids = ProviderIds::new();
    ids.insert("Tvdb".into(), s.id.to_string());
    if let Some(slug) = s.slug.clone().filter(|v| !v.is_empty()) {
        ids.insert("TvdbSlug".into(), slug);
    }
    add_remote_ids(&mut ids, &s.remote_ids);
    let collections: Vec<String> = s.lists.iter().filter(|l| l.is_official && l.id > 0).map(|l| l.id.to_string()).collect();
    if !collections.is_empty() {
        ids.insert("TvdbCollection".into(), collections.join(";"));
    }

    let status = s.status.as_ref().and_then(|st| st.name.as_deref()).and_then(|st| match st.to_ascii_lowercase().as_str() {
        "continuing" => Some("Continuing"),
        "ended" => Some("Ended"),
        "upcoming" => Some("Unreleased"),
        _ => None,
    });
    let premiere = date(s.first_aired.as_deref());
    let end_date = (status == Some("Ended") && !s.seasons.is_empty()).then(|| date(s.last_aired.as_deref())).flatten();

    let air_days = s
        .airs_days
        .as_ref()
        .map(|d| {
            let flags = [d.sunday, d.monday, d.tuesday, d.wednesday, d.thursday, d.friday, d.saturday];
            DAYS.iter().zip(flags).filter(|(_, on)| *on).map(|(day, _)| day.to_string()).collect()
        })
        .unwrap_or_default();

    let mut studios: Vec<String> = Vec::new();
    for net in [&s.original_network, &s.latest_network].into_iter().flatten() {
        if !net.name.trim().is_empty() && !studios.contains(&net.name) {
            studios.push(net.name.clone());
        }
    }

    let mut actors: Vec<&crate::model::Character> = s
        .characters
        .iter()
        .filter(|c| c.kind == Some(3) || c.people_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("Actor")))
        .collect();
    actors.sort_by_key(|c| c.sort.unwrap_or(i64::MAX));
    let people = actors
        .into_iter()
        .filter_map(|c| {
            let name = c.person_name.as_deref().map(str::trim).filter(|n| !n.is_empty())?;
            let mut person_ids = ProviderIds::new();
            if let Some(pid) = c.people_id.filter(|p| *p > 0) {
                person_ids.insert("Tvdb".into(), pid.to_string());
            }
            Some(PersonInfo {
                name: name.to_owned(),
                role: c.name.clone().filter(|r| !r.trim().is_empty()),
                kind: PersonKind::Actor,
                image_url: valid_image_url(c.person_img_url.as_deref()),
                provider_ids: person_ids,
                sort_order: c.sort.map(|s| s as i32),
            })
        })
        .collect();

    ItemMetadata {
        name,
        original_title: rt.settings.original_title.then(|| s.name.clone()).filter(|n| !n.trim().is_empty()),
        overview,
        production_year: year_of(premiere.as_deref()),
        premiere_date: premiere,
        end_date,
        status: status.map(str::to_owned),
        air_days,
        air_time: s.airs_time.clone().filter(|t| !t.trim().is_empty()),
        runtime_ticks: s.average_runtime.filter(|m| *m > 0).map(|m| m * 600_000_000),
        genres: s.genres.iter().map(|g| g.name.clone()).filter(|g| !g.is_empty()).collect(),
        studios,
        tags: country.into_iter().collect(),
        people,
        provider_ids: ids,
        ..Default::default()
    }
}
