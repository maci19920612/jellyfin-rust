//! Full episode lists for missing-episode placeholders (port of upstream's
//! TvdbMissingEpisodeProvider.GetAllEpisodes).

use std::collections::{BTreeSet, HashMap};

use jf_plugin_sdk::*;

use crate::client::TvdbError;
use crate::lang::tvdb_language;
use crate::model::EpisodeBase;
use crate::plugin::Runtime;
use crate::util::{date, tvdb_id};

fn text(t: &Option<String>) -> Option<String> {
    t.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned)
}

pub async fn list(rt: &Runtime, params: &EpisodesParams) -> Result<EpisodeListResult, TvdbError> {
    // Upstream lists nothing when every placeholder is to be removed.
    if rt.settings.remove_all_missing_episodes_on_refresh {
        return Ok(EpisodeListResult { remove_all_missing: true, ..Default::default() });
    }
    let Some(series_id) = tvdb_id(&params.series_provider_ids) else { return Ok(EpisodeListResult::default()) };
    let order = params.display_order.as_deref().map(str::trim).filter(|o| !o.is_empty()).unwrap_or("official");
    let all = rt.tvdb.series_episodes(series_id, order, None, None, None).await?.episodes;

    // Names and overviews in the metadata language, where TheTVDB has them.
    let mut translated: HashMap<i64, EpisodeBase> = HashMap::new();
    let language = if params.language.trim().is_empty() { rt.language.as_str() } else { params.language.as_str() };
    if let Some(lang) = tvdb_language(language) {
        match rt.tvdb.series_episodes_in(series_id, order, &lang).await {
            Ok(list) => translated = list.episodes.into_iter().map(|e| (e.id, e)).collect(),
            Err(TvdbError::NotFound) => {}
            Err(e) => return Err(e),
        }
    }

    let aired_order = order == "official";
    let mut seasons = BTreeSet::new();
    let mut episodes = Vec::new();
    for e in all {
        let (Some(season), Some(number)) = (e.season_number, e.number) else { continue };
        if season == 0 && !rt.settings.include_missing_specials {
            continue;
        }
        let t = translated.get(&e.id);
        let mut ids = ProviderIds::new();
        ids.insert("Tvdb".into(), e.id.to_string());
        seasons.insert(season as i32);
        episodes.push(EpisodeInfo {
            season_number: season as i32,
            episode_number: number as i32,
            name: t.and_then(|t| text(&t.name)).or_else(|| text(&e.name)),
            premiere_date: date(e.aired.as_deref()),
            overview: t.and_then(|t| text(&t.overview)).or_else(|| text(&e.overview)),
            provider_ids: ids,
            airs_before_season_number: e.airs_before_season.filter(|_| aired_order).map(|n| n as i32),
            airs_before_episode_number: e.airs_before_episode.filter(|_| aired_order).map(|n| n as i32),
            airs_after_season_number: e.airs_after_season.filter(|_| aired_order).map(|n| n as i32),
        });
    }
    episodes.sort_by_key(|e| (e.season_number, e.episode_number));
    Ok(EpisodeListResult { seasons: seasons.into_iter().collect(), episodes, remove_all_missing: false })
}
