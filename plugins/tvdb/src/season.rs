//! Seasons (port of upstream's TvdbSeasonProvider).

use jf_plugin_sdk::*;

use crate::client::TvdbError;
use crate::lang::LanguagePrefs;
use crate::plugin::Runtime;
use crate::util::*;

/// The season's TheTVDB id: its own, or the series' season with this number in the series'
/// episode order (`official` by default).
pub async fn find_season_id(rt: &Runtime, lookup: &Lookup) -> Result<Option<i64>, TvdbError> {
    if let Some(id) = tvdb_id(&lookup.provider_ids) {
        return Ok(Some(id));
    }
    let (Some(number), Some(series)) = (lookup.index_number, lookup.series.as_ref()) else { return Ok(None) };
    let Some(series_id) = tvdb_id(&series.provider_ids) else { return Ok(None) };
    let order = series.display_order.as_deref().filter(|o| !o.is_empty()).unwrap_or("official");
    let s = rt.tvdb.series_extended(series_id, None, true).await?;
    Ok(s.seasons
        .iter()
        .find(|season| {
            season.number == Some(number as i64)
                && season.kind.as_ref().and_then(|k| k.kind.as_deref()).is_some_and(|k| k.eq_ignore_ascii_case(order))
        })
        .map(|season| season.id))
}

pub async fn metadata(rt: &Runtime, lookup: &Lookup) -> Result<Option<ItemMetadata>, TvdbError> {
    let Some(id) = find_season_id(rt, lookup).await? else { return Ok(None) };
    let season = match rt.tvdb.season_extended(id).await {
        Ok(s) => s,
        Err(TvdbError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let prefs = LanguagePrefs::new(&rt.language, &rt.settings.fallback_languages, false);
    let mut ids = ProviderIds::new();
    ids.insert("Tvdb".into(), season.id.to_string());
    let mut meta = ItemMetadata {
        overview: prefs.overview(season.translations.as_ref(), None),
        index_number: lookup.index_number,
        provider_ids: ids,
        ..Default::default()
    };
    if rt.settings.import_season_name {
        let original = season.name.clone().filter(|n| !n.trim().is_empty());
        meta.name = prefs
            .name_with_aliases(season.translations.as_ref(), None)
            .or_else(|| original.clone().filter(|_| rt.settings.fallback_to_original_language));
        meta.original_title = original;
    }
    Ok(Some(meta))
}
