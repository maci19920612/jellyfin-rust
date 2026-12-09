//! Links to an item on other sites: built-in ones from well-known provider ids, and the active
//! plugins' `externalUrls` templates.

use std::collections::BTreeMap;

use jf_db::ItemRow;
use jf_plugin_sdk::manifest::render_external_url;
use jf_plugin_sdk::ItemKind;
use jf_plugins::ActivePlugin;

pub use crate::dto::ExternalUrlDto;

/// The item's links: IMDb, TheMovieDb and TVMaze from their ids, then one per plugin (the first
/// of its templates for the item's kind whose placeholders all have values). `series` is the
/// series of a season or episode.
pub fn external_urls(item: &ItemRow, series: Option<&ItemRow>, plugins: &[ActivePlugin]) -> Vec<ExternalUrlDto> {
    let ids = item.provider_ids();
    let mut out = Vec::new();
    let mut push = |name: &str, url: String| {
        if !out.iter().any(|l: &ExternalUrlDto| l.url == url) {
            out.push(ExternalUrlDto { name: name.to_owned(), url });
        }
    };
    let tmdb_kind = match item.item_type.as_str() {
        "Movie" => Some("movie"),
        "Series" => Some("tv"),
        "Person" => Some("person"),
        _ => None,
    };
    if let Some(id) = ids.get("Imdb").filter(|v| !v.is_empty()) {
        let kind = if item.item_type == "Person" { "name" } else { "title" };
        push("IMDb", format!("https://www.imdb.com/{kind}/{id}"));
    }
    if let (Some(id), Some(kind)) = (ids.get("Tmdb").filter(|v| !v.is_empty()), tmdb_kind) {
        push("TheMovieDb", format!("https://www.themoviedb.org/{kind}/{id}"));
    }
    if let Some(id) = ids.get("TvMaze").filter(|v| !v.is_empty())
        && item.item_type == "Series"
    {
        push("TVMaze", format!("https://www.tvmaze.com/shows/{id}"));
    }

    let Some(kind) = ItemKind::parse(&item.item_type) else { return out };
    let values = template_values(item, series);
    for plugin in plugins {
        let link = plugin
            .manifest
            .external_urls
            .iter()
            .filter(|t| t.kind == kind)
            .find_map(|t| render_external_url(&t.template, &values).map(|url| (t.name.clone(), url)));
        if let Some((name, url)) = link {
            push(&name, url);
        }
    }
    out
}

/// Placeholder values: the item's provider ids, `displayOrder` (the series' episode order),
/// `indexNumber`, `parentIndexNumber`, and `series.<Key>` for the series' provider ids.
fn template_values(item: &ItemRow, series: Option<&ItemRow>) -> BTreeMap<String, String> {
    let mut values = item.provider_ids();
    let order = series.or(Some(item).filter(|i| i.item_type == "Series")).and_then(|s| s.display_order.clone());
    if let Some(order) = order {
        values.insert("displayOrder".into(), order);
    }
    if let Some(n) = item.index_number {
        values.insert("indexNumber".into(), n.to_string());
    }
    if let Some(n) = item.parent_index_number {
        values.insert("parentIndexNumber".into(), n.to_string());
    }
    if let Some(series) = series {
        for (key, value) in series.provider_ids() {
            values.insert(format!("series.{key}"), value);
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use jf_plugin_sdk::manifest::Manifest;
    use serde_json::json;

    use super::*;

    fn row(kind: &str, ids: &[(&str, &str)]) -> ItemRow {
        let mut r = ItemRow { id: "i".into(), item_type: kind.into(), name: "X".into(), ..Default::default() };
        r.set_provider_ids(&ids.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        r
    }

    fn tvdb_like() -> ActivePlugin {
        let manifest = Manifest::parse(
            &json!({
                "id": "9b5694ab-0c49-48cb-aab5-700828a1e5ce", "name": "TheTVDB", "version": "1", "entry": "x",
                "kinds": ["Series", "Season", "Episode"],
                "externalUrls": [
                    { "kind": "Series", "name": "TheTVDB", "template": "https://www.thetvdb.com/series/{TvdbSlug}" },
                    { "kind": "Series", "name": "TheTVDB", "template": "https://www.thetvdb.com/?tab=series&id={Tvdb}" },
                    { "kind": "Season", "name": "TheTVDB", "template": "https://www.thetvdb.com/series/{series.TvdbSlug}/seasons/{displayOrder}/{indexNumber}" },
                    { "kind": "Episode", "name": "TheTVDB", "template": "https://www.thetvdb.com/series/{series.TvdbSlug}/episodes/{Tvdb}" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        ActivePlugin {
            id: "9b5694ab0c4948cbaab5700828a1e5ce".into(),
            name: "TheTVDB".into(),
            provider_name: "TheTVDB".into(),
            manifest: Arc::new(manifest),
            capabilities: vec![],
        }
    }

    fn pairs(links: &[ExternalUrlDto]) -> Vec<(&str, &str)> {
        links.iter().map(|l| (l.name.as_str(), l.url.as_str())).collect()
    }

    #[test]
    fn builtin_links_from_provider_ids() {
        let movie = row("Movie", &[("Imdb", "tt0000001"), ("Tmdb", "5")]);
        assert_eq!(
            pairs(&external_urls(&movie, None, &[])),
            [("IMDb", "https://www.imdb.com/title/tt0000001"), ("TheMovieDb", "https://www.themoviedb.org/movie/5")]
        );
        let series = row("Series", &[("Tmdb", "7"), ("TvMaze", "9")]);
        assert_eq!(
            pairs(&external_urls(&series, None, &[])),
            [("TheMovieDb", "https://www.themoviedb.org/tv/7"), ("TVMaze", "https://www.tvmaze.com/shows/9")]
        );
        assert!(external_urls(&row("Episode", &[("Tmdb", "1")]), None, &[]).is_empty(), "no TMDB link for episodes");
    }

    #[test]
    fn plugin_template_falls_back_to_second() {
        let plugins = [tvdb_like()];
        let with_id = row("Series", &[("Tvdb", "81189")]);
        assert_eq!(
            pairs(&external_urls(&with_id, None, &plugins)),
            [("TheTVDB", "https://www.thetvdb.com/?tab=series&id=81189")]
        );
        let with_slug = row("Series", &[("Tvdb", "81189"), ("TvdbSlug", "example-show")]);
        assert_eq!(
            pairs(&external_urls(&with_slug, None, &plugins)),
            [("TheTVDB", "https://www.thetvdb.com/series/example-show")]
        );
        assert!(external_urls(&row("Series", &[]), None, &plugins).is_empty());
    }

    #[test]
    fn season_link_uses_series_values() {
        let mut series = row("Series", &[("Tvdb", "81189"), ("TvdbSlug", "example-show")]);
        series.display_order = Some("dvd".into());
        let mut season = row("Season", &[]);
        season.index_number = Some(2);
        assert_eq!(
            pairs(&external_urls(&season, Some(&series), &[tvdb_like()])),
            [("TheTVDB", "https://www.thetvdb.com/series/example-show/seasons/dvd/2")]
        );
        let episode = row("Episode", &[("Tvdb", "555")]);
        assert_eq!(
            pairs(&external_urls(&episode, Some(&series), &[tvdb_like()])),
            [("TheTVDB", "https://www.thetvdb.com/series/example-show/episodes/555")]
        );
    }
}
