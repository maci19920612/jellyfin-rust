//! People (port of upstream's TvdbPersonProvider).

use jf_plugin_sdk::*;

use crate::client::TvdbError;
use crate::lang::LanguagePrefs;
use crate::model::PeopleExtended;
use crate::plugin::Runtime;
use crate::series::{find_by_name, find_by_remote_id, rank_results, search_by_name};
use crate::util::*;

/// TheTVDB's search type for people.
const KIND: &str = "person";

/// The person's TheTVDB id: from their ids, from their IMDb, Zap2It or TheMovieDb id, or the
/// best name match.
pub async fn find_person_id(rt: &Runtime, lookup: &Lookup) -> Result<Option<i64>, TvdbError> {
    if let Some(id) = tvdb_id(&lookup.provider_ids) {
        return Ok(Some(id));
    }
    if let Some(id) = find_by_remote_id(rt, &lookup.provider_ids, |r| r.people.as_ref().map(|p| p.id)).await? {
        return Ok(Some(id));
    }
    find_by_name(rt, &Lookup { year: None, ..lookup.clone() }, KIND).await
}

pub async fn search(rt: &Runtime, params: &SearchParams) -> Result<Vec<RemoteSearchResult>, TvdbError> {
    let has_ids = tvdb_id(&params.provider_ids).is_some()
        || ["Imdb", "Zap2It", "Tmdb"].iter().any(|k| params.provider_ids.contains_key(*k));
    if has_ids {
        let lookup = Lookup { name: params.name.clone(), provider_ids: params.provider_ids.clone(), ..Default::default() };
        let Some(id) = find_person_id(rt, &lookup).await? else { return Ok(Vec::new()) };
        let p = rt.tvdb.people_extended(id).await?;
        let meta = map_person(rt, &p);
        return Ok(vec![RemoteSearchResult {
            name: meta.name.clone().unwrap_or_else(|| p.name.clone()),
            overview: meta.overview.clone(),
            image_url: valid_image_url(p.image.as_deref()),
            provider_ids: meta.provider_ids,
            ..Default::default()
        }]);
    }
    let results = search_by_name(rt, params.name.trim(), KIND).await?;
    Ok(rank_results(rt, results, params.name.trim(), None).into_iter().map(|(_, r)| r).collect())
}

pub async fn metadata(rt: &Runtime, lookup: &Lookup) -> Result<Option<ItemMetadata>, TvdbError> {
    let Some(id) = find_person_id(rt, lookup).await? else { return Ok(None) };
    match rt.tvdb.people_extended(id).await {
        Ok(p) => Ok(Some(map_person(rt, &p))),
        Err(TvdbError::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Name and biography in the metadata language (or a fallback), birth and death dates,
/// birthplace and ids.
pub fn map_person(rt: &Runtime, p: &PeopleExtended) -> ItemMetadata {
    let prefs = LanguagePrefs::new(&rt.language, &rt.settings.fallback_languages, false);
    // A person always keeps a name: the translated one, else the original.
    let name = prefs.name(p.translations.as_ref(), None).or_else(|| Some(p.name.clone())).filter(|n| !n.trim().is_empty());
    // A translated overview, else the first biography in the preferred languages.
    let biography = || {
        prefs.order.iter().find_map(|lang| {
            p.biographies
                .iter()
                .find(|b| b.language.eq_ignore_ascii_case(lang))
                .and_then(|b| b.biography.as_deref())
                .map(str::trim)
                .filter(|b| !b.is_empty())
                .map(str::to_owned)
        })
    };
    let mut ids = ProviderIds::new();
    ids.insert("Tvdb".into(), p.id.to_string());
    add_remote_ids(&mut ids, &p.remote_ids);
    ItemMetadata {
        name,
        overview: prefs.overview(p.translations.as_ref(), None).map(|o| o.trim().to_owned()).or_else(biography),
        premiere_date: date(p.birth.as_deref()),
        end_date: date(p.death.as_deref()),
        production_locations: p.birth_place.iter().map(|b| b.trim().to_owned()).filter(|b| !b.is_empty()).collect(),
        provider_ids: ids,
        ..Default::default()
    }
}
