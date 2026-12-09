//! Missing-episode placeholders: virtual seasons and episodes from a plugin's episode list.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use jf_db::{new_id, normalize_id, ItemQuery, ItemRow, VirtualItems};
use jf_model::make_sort_name;
use jf_plugin_sdk::{Capability, EpisodeInfo, EpisodeListResult, EpisodesParams, ItemKind};

use crate::error::ApiError;
use crate::providers::{metadata_sources, SourceId};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReconcileSummary {
    pub added: usize,
    pub removed: usize,
}

/// Which placeholders a listing returns: what the request asks with `IsMissing` or
/// `LocationTypes` (`FileSystem`, `Virtual`), else both when `show_by_default` (the user's
/// "display missing episodes" setting, for season and episode lists), else none.
pub fn virtual_filter(is_missing: Option<bool>, location_types: Option<&str>, show_by_default: bool) -> VirtualItems {
    if let Some(missing) = is_missing {
        return if missing { VirtualItems::Only } else { VirtualItems::Hide };
    }
    if let Some(types) = location_types {
        let types: Vec<String> = types.split(',').map(|t| t.trim().to_ascii_lowercase()).filter(|t| !t.is_empty()).collect();
        let has_virtual = types.iter().any(|t| t == "virtual");
        let has_files = types.iter().any(|t| t == "filesystem");
        match (has_files, has_virtual) {
            (true, true) => return VirtualItems::Show,
            (false, true) => return VirtualItems::Only,
            (true, false) => return VirtualItems::Hide,
            (false, false) => {}
        }
    }
    if show_by_default { VirtualItems::Show } else { VirtualItems::Hide }
}

/// After a series refresh: asks the first enabled metadata source of the library that is a
/// plugin with an episode list for the series' episodes, and reconciles the placeholders.
/// `None` when no such source is enabled.
pub async fn refresh_missing(state: &AppState, series: &ItemRow, language: &str) -> Result<Option<ReconcileSummary>, ApiError> {
    let Some(library) = state.db.get_library(&series.library_id).await? else { return Ok(None) };
    let active = state.plugins.active().await;
    for source in metadata_sources(state, &library, ItemKind::Series).await {
        let SourceId::Plugin(id) = &source.id else { continue };
        let Some(plugin) = active.iter().find(|p| normalize_id(&p.id) == normalize_id(id)) else { continue };
        if !plugin.supports(Capability::EpisodeList, ItemKind::Series) {
            continue;
        }
        let params = EpisodesParams {
            series_provider_ids: series.provider_ids(),
            display_order: series.display_order.clone(),
            language: language.to_owned(),
        };
        let list = state
            .plugins
            .list_episodes(id, params)
            .await
            .map_err(|e| ApiError::BadGateway(format!("{}: {e}", plugin.name)))?;
        return reconcile_missing(state, series, &list).await.map(Some);
    }
    Ok(None)
}

/// Makes the series' placeholders match `list`: with `remove_all_missing` every placeholder goes
/// first; placeholders are added for listed episodes no item has, and removed when a file now
/// has the episode or the list no longer names it. Virtual seasons are added as episodes need
/// them and removed when left empty.
pub async fn reconcile_missing(state: &AppState, series: &ItemRow, list: &EpisodeListResult) -> Result<ReconcileSummary, ApiError> {
    let db = &state.db;
    let mut summary = ReconcileSummary::default();
    if list.remove_all_missing {
        summary.removed += db.delete_virtual_children(&series.id).await? as usize;
    }
    let (children, _) = db
        .query_items(&ItemQuery {
            series_id: Some(series.id.clone()),
            include_item_types: vec!["Season".to_string(), "Episode".to_string()],
            virtual_items: VirtualItems::Show,
            ..Default::default()
        })
        .await?;

    let mut seasons: HashMap<i32, ItemRow> = HashMap::new();
    for season in children.iter().filter(|c| c.item_type == "Season") {
        if let Some(n) = season.index_number
            && seasons.get(&n).is_none_or(|known| known.is_virtual)
        {
            seasons.insert(n, season.clone());
        }
    }
    let key = |e: &ItemRow| Some((e.parent_index_number?, e.index_number?));
    let episodes: Vec<&ItemRow> = children.iter().filter(|c| c.item_type == "Episode").collect();
    let real: HashSet<(i32, i32)> = episodes.iter().filter(|e| !e.is_virtual).filter_map(|e| key(e)).collect();
    let listed: HashSet<(i32, i32)> = list.episodes.iter().map(|e| (e.season_number, e.episode_number)).collect();

    let mut placeholders: HashMap<(i32, i32), ItemRow> = HashMap::new();
    for e in episodes.iter().filter(|e| e.is_virtual) {
        match key(e) {
            Some(k) if listed.contains(&k) && !real.contains(&k) && !placeholders.contains_key(&k) => {
                placeholders.insert(k, (*e).clone());
            }
            _ => {
                db.delete_item(&e.id).await?;
                summary.removed += 1;
            }
        }
    }

    let now = Utc::now().to_rfc3339();
    for info in &list.episodes {
        let k = (info.season_number, info.episode_number);
        if real.contains(&k) {
            continue;
        }
        if let Some(existing) = placeholders.get(&k) {
            // Keep its text up to date with the list.
            let mut row = existing.clone();
            fill_episode(&mut row, info);
            if (&row.name, &row.overview, &row.premiere_date, &row.provider_ids_json)
                != (&existing.name, &existing.overview, &existing.premiere_date, &existing.provider_ids_json)
            {
                row.date_modified = now.clone();
                db.upsert_item(&row).await?;
            }
            continue;
        }
        let season = match seasons.get(&info.season_number) {
            Some(season) => season.clone(),
            None => {
                let season = virtual_season(series, info.season_number, &now);
                db.upsert_item(&season).await?;
                summary.added += 1;
                seasons.insert(info.season_number, season.clone());
                season
            }
        };
        let mut row = ItemRow {
            id: new_id(),
            parent_id: Some(season.id.clone()),
            library_id: series.library_id.clone(),
            item_type: "Episode".to_string(),
            index_number: Some(info.episode_number),
            parent_index_number: Some(info.season_number),
            series_id: Some(series.id.clone()),
            series_name: Some(series.name.clone()),
            season_id: Some(season.id.clone()),
            is_virtual: true,
            date_created: now.clone(),
            date_modified: now.clone(),
            ..Default::default()
        };
        fill_episode(&mut row, info);
        db.upsert_item(&row).await?;
        summary.added += 1;
    }
    summary.removed += db.delete_empty_virtual_seasons(&series.id).await? as usize;
    Ok(summary)
}

fn fill_episode(row: &mut ItemRow, info: &EpisodeInfo) {
    let name = info
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Episode {}", info.episode_number));
    row.sort_name = make_sort_name(&name);
    row.name = name;
    row.overview = info.overview.clone().filter(|o| !o.trim().is_empty());
    row.premiere_date = info.premiere_date.clone();
    row.production_year = info.premiere_date.as_deref().and_then(|d| d.get(..4)).and_then(|y| y.parse().ok());
    row.airs_before_season_number = info.airs_before_season_number;
    row.airs_before_episode_number = info.airs_before_episode_number;
    row.airs_after_season_number = info.airs_after_season_number;
    row.set_provider_ids(&info.provider_ids);
}

fn virtual_season(series: &ItemRow, number: i32, now: &str) -> ItemRow {
    ItemRow {
        id: new_id(),
        parent_id: Some(series.id.clone()),
        library_id: series.library_id.clone(),
        item_type: "Season".to_string(),
        name: if number == 0 { "Specials".to_string() } else { format!("Season {number}") },
        sort_name: format!("{number:04}"),
        index_number: Some(number),
        series_id: Some(series.id.clone()),
        series_name: Some(series.name.clone()),
        is_virtual: true,
        date_created: now.to_owned(),
        date_modified: now.to_owned(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_follows_the_request_then_the_user() {
        assert_eq!(virtual_filter(Some(true), None, false), VirtualItems::Only);
        assert_eq!(virtual_filter(Some(false), Some("Virtual"), true), VirtualItems::Hide);
        assert_eq!(virtual_filter(None, Some("Virtual"), false), VirtualItems::Only);
        assert_eq!(virtual_filter(None, Some("FileSystem, virtual"), false), VirtualItems::Show);
        assert_eq!(virtual_filter(None, Some("FileSystem"), true), VirtualItems::Hide);
        assert_eq!(virtual_filter(None, Some(""), true), VirtualItems::Show);
        assert_eq!(virtual_filter(None, None, false), VirtualItems::Hide);
    }
}
