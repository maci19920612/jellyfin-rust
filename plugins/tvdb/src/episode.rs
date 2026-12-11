//! Episodes in every display order (port of upstream's GetEpisodeTvdbId and
//! TvdbEpisodeProvider).

use jf_plugin_sdk::*;

use crate::client::TvdbError;
use crate::lang::LanguagePrefs;
use crate::plugin::Runtime;
use crate::util::*;

/// Orders where the file's numbers are that order's season and episode numbers.
const NUMBERED_ORDERS: [&str; 5] = ["regional", "alternate", "altdvd", "dvd", "alttwo"];

/// How to look an episode up: TheTVDB season type, season, episode, air date.
#[derive(Debug, PartialEq)]
pub struct EpisodeQuery {
    pub season_type: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub air_date: Option<String>,
}

/// The query for the file's numbers in the series' order. In absolute order every episode is in
/// season 1 except specials, which are looked up in aired order. Without a number, the premiere
/// date is used.
pub fn episode_query(lookup: &Lookup) -> Option<EpisodeQuery> {
    let order = lookup.series.as_ref().and_then(|s| s.display_order.clone()).unwrap_or_default().to_lowercase();
    if let Some(index) = lookup.index_number {
        let parent = lookup.parent_index_number;
        let (season_type, season) = if NUMBERED_ORDERS.contains(&order.as_str()) {
            (order.clone(), parent.unwrap_or(1))
        } else if order == "absolute" {
            if parent == Some(0) { ("official".to_owned(), 0) } else { ("absolute".to_owned(), 1) }
        } else {
            ("official".to_owned(), parent.unwrap_or(1))
        };
        return Some(EpisodeQuery { season_type, season: Some(season), episode: Some(index), air_date: None });
    }
    let air_date = date(lookup.premiere_date.as_deref())?;
    Some(EpisodeQuery { season_type: "official".into(), season: None, episode: None, air_date: Some(air_date) })
}

pub async fn find_episode_id(rt: &Runtime, lookup: &Lookup) -> Result<Option<i64>, TvdbError> {
    if let Some(id) = tvdb_id(&lookup.provider_ids) {
        return Ok(Some(id));
    }
    let Some(series_id) = lookup.series.as_ref().and_then(|s| tvdb_id(&s.provider_ids)) else { return Ok(None) };
    let Some(q) = episode_query(lookup) else { return Ok(None) };
    let found = match rt.tvdb.series_episodes(series_id, &q.season_type, q.season, q.episode, q.air_date.as_deref()).await {
        Ok(found) => found,
        Err(TvdbError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(found.episodes.first().map(|e| e.id).filter(|id| *id > 0))
}

pub async fn metadata(rt: &Runtime, lookup: &Lookup) -> Result<Option<ItemMetadata>, TvdbError> {
    let Some(id) = find_episode_id(rt, lookup).await? else { return Ok(None) };
    let ep = match rt.tvdb.episode_extended(id).await {
        Ok(e) => e,
        Err(TvdbError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let prefs = LanguagePrefs::new(&rt.language, &rt.settings.fallback_languages, false);
    let fallback = |text: Option<&String>| text.filter(|t| rt.settings.fallback_to_original_language && !t.trim().is_empty()).cloned();
    let mut ids = ProviderIds::new();
    ids.insert("Tvdb".into(), ep.id.to_string());
    add_remote_ids(&mut ids, &ep.remote_ids);
    ids.retain(|k, _| k == "Tvdb" || k == "Imdb");

    let order = lookup.series.as_ref().and_then(|s| s.display_order.clone()).unwrap_or_default();
    let aired_order = order.is_empty() || order.eq_ignore_ascii_case("official");
    let aired = date(ep.aired.as_deref());
    let kinds = [PersonKind::Actor, PersonKind::Director, PersonKind::Writer, PersonKind::GuestStar];
    Ok(Some(ItemMetadata {
        name: prefs.name(ep.translations.as_ref(), None).or_else(|| fallback(ep.name.as_ref())),
        original_title: ep.name.clone().filter(|n| !n.trim().is_empty()),
        overview: prefs.overview(ep.translations.as_ref(), None).or_else(|| fallback(ep.overview.as_ref())),
        production_year: year_of(aired.as_deref()),
        premiere_date: aired,
        index_number: lookup.index_number.or(ep.number.map(|n| n as i32)),
        parent_index_number: lookup.parent_index_number.or(ep.season_number.map(|n| n as i32)).or(Some(1)),
        airs_before_season_number: ep.airs_before_season.filter(|_| aired_order).map(|n| n as i32),
        airs_before_episode_number: ep.airs_before_episode.filter(|_| aired_order).map(|n| n as i32),
        airs_after_season_number: ep.airs_after_season.filter(|_| aired_order).map(|n| n as i32),
        people: ep.characters.iter().filter_map(|c| crate::people::person(c, &kinds)).collect(),
        provider_ids: ids,
        ..Default::default()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(order: Option<&str>, parent: Option<i32>, index: Option<i32>) -> Lookup {
        Lookup {
            index_number: index,
            parent_index_number: parent,
            series: Some(SeriesRef { display_order: order.map(str::to_owned), ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn queries_per_order() {
        let q = |order, parent, index| episode_query(&lookup(order, parent, index)).unwrap();
        assert_eq!(q(None, Some(2), Some(5)).season_type, "official");
        assert_eq!(q(Some("alttwo"), None, Some(5)).season, Some(1));
        assert_eq!(q(Some("altdvd"), Some(3), Some(5)).season_type, "altdvd");
        assert_eq!(q(Some("absolute"), Some(3), Some(25)).season, Some(1));
        assert_eq!(q(Some("absolute"), Some(0), Some(2)).season_type, "official");
        assert!(episode_query(&lookup(None, Some(1), None)).is_none());
    }
}
