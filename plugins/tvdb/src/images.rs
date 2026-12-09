//! Images (ports of upstream's series, season, episode, movie and person image providers).

use jf_plugin_sdk::*;

use crate::client::TvdbError;
use crate::lang::{jellyfin_language, tvdb_language};
use crate::model::Artwork;
use crate::plugin::Runtime;
use crate::util::*;

/// The image type for a TheTVDB artwork type name.
fn image_type(name: &str) -> Option<ImageType> {
    match name.to_ascii_lowercase().as_str() {
        "poster" => Some(ImageType::Primary),
        "banner" => Some(ImageType::Banner),
        "background" | "fanart" => Some(ImageType::Backdrop),
        "clearlogo" => Some(ImageType::Logo),
        "clearart" => Some(ImageType::Art),
        _ => None,
    }
}

fn type_rank(t: ImageType) -> u8 {
    match t {
        ImageType::Primary => 0,
        ImageType::Backdrop => 1,
        ImageType::Banner => 2,
        ImageType::Logo => 3,
        ImageType::Art => 4,
        ImageType::Thumb => 5,
    }
}

/// Artworks of a record type (`series`, `season`, `movie`) as images, by type, then the metadata
/// language first, images without a language next, then by TheTVDB's score.
async fn artworks_to_images(rt: &Runtime, artworks: &[Artwork], record_type: &str) -> Result<Vec<RemoteImage>, TvdbError> {
    let types = rt.tvdb.artwork_types().await?;
    let preferred = tvdb_language(&rt.language).unwrap_or_else(|| "eng".into());
    let mut out: Vec<(u8, u8, i64, RemoteImage)> = artworks
        .iter()
        .filter_map(|a| {
            let t = types.iter().find(|t| t.id == a.kind && t.record_type.as_deref().is_some_and(|r| r.eq_ignore_ascii_case(record_type)))?;
            let image_type = image_type(&t.name)?;
            let url = valid_image_url(Some(&a.image))?;
            let lang = a.language.as_deref().filter(|l| !l.is_empty());
            let lang_rank = match lang {
                Some(l) if l.eq_ignore_ascii_case(&preferred) => 0,
                None => 1,
                Some(_) => 2,
            };
            let score = a.score.unwrap_or(0.0) as i64;
            Some((
                type_rank(image_type),
                lang_rank,
                -score,
                RemoteImage {
                    image_type,
                    url,
                    language: lang.and_then(jellyfin_language),
                    width: a.width.filter(|w| *w > 0),
                    height: a.height.filter(|h| *h > 0),
                    community_rating: None,
                    vote_count: None,
                },
            ))
        })
        .collect();
    out.sort_by_key(|(t, l, s, _)| (*t, *l, *s));
    Ok(out.into_iter().map(|(_, _, _, i)| i).collect())
}

fn single(url: Option<&str>) -> Vec<RemoteImage> {
    valid_image_url(url)
        .map(|url| RemoteImage { image_type: ImageType::Primary, url, ..Default::default() })
        .into_iter()
        .collect()
}

pub async fn list(rt: &Runtime, params: &ImagesParams) -> Result<Vec<RemoteImage>, TvdbError> {
    let lookup = &params.lookup;
    let images = match params.kind {
        ItemKind::Series => match crate::series::find_series_id(rt, lookup).await? {
            Some(id) => artworks_to_images(rt, &rt.tvdb.series_artworks(id, None, None).await?.artworks, "series").await?,
            None => Vec::new(),
        },
        ItemKind::Season => {
            let mut id = crate::season::find_season_id(rt, lookup).await?;
            // A season missing from the series' order falls back to the aired order's.
            if id.is_none()
                && let Some(series) = &lookup.series
                && series.display_order.as_deref().is_some_and(|o| !o.is_empty() && o != "official")
            {
                let mut aired = lookup.clone();
                if let Some(s) = aired.series.as_mut() {
                    s.display_order = None;
                }
                id = crate::season::find_season_id(rt, &aired).await?;
            }
            match id {
                Some(id) => artworks_to_images(rt, &rt.tvdb.season_extended(id).await?.artwork, "season").await?,
                None => Vec::new(),
            }
        }
        ItemKind::Episode => match crate::episode::find_episode_id(rt, lookup).await? {
            Some(id) => single(rt.tvdb.episode_extended(id).await?.image.as_deref()),
            None => Vec::new(),
        },
        ItemKind::Movie => match crate::movie::find_movie_id(rt, lookup).await? {
            Some(id) => artworks_to_images(rt, &rt.tvdb.movie_extended(id).await?.artworks, "movie").await?,
            None => Vec::new(),
        },
        ItemKind::Person => match tvdb_id(&lookup.provider_ids) {
            Some(id) => single(rt.tvdb.people_extended(id).await?.image.as_deref()),
            None => Vec::new(),
        },
        ItemKind::BoxSet => Vec::new(),
    };
    Ok(if params.types.is_empty() { images } else { images.into_iter().filter(|i| params.types.contains(&i.image_type)).collect() })
}
