//! Refreshing an item: local data first (NFO, probe, local images), then the library's metadata
//! providers in order, then images from its image providers.

use std::path::Path as FsPath;

use chrono::Utc;
use jf_db::{ItemQuery, ItemRow, LibraryRow};
use jf_metadata::{
    discover_dir_images, discover_file_images, parse_nfo_file, TmdbMediaMetadata, TmdbProvider,
    TvMazeCastMember, TvMazeProvider, TvMazeShowMetadata,
};
use jf_model::make_sort_name;
use jf_plugin_sdk::{
    Capability, GetParams, ImageType, ImagesParams, ItemKind, ItemMetadata, Lookup, PersonInfo, PersonKind,
    RemoteImage, SeriesRef,
};
use tracing::debug;

use crate::error::ApiError;
use crate::providers::{self, Builtin, Source, SourceId};
use crate::routes::metadata::clear_cached_visuals;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, Default)]
pub struct RefreshOptions {
    /// Replace fields the providers have values for (otherwise only empty fields are filled).
    pub full_refresh: bool,
    /// Delete the item's images first and download them again.
    pub replace_images: bool,
}

pub async fn refresh_item(state: &AppState, item_id: &str, opts: RefreshOptions) -> Result<(), ApiError> {
    let mut item = state
        .db
        .get_item_by_id(item_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Item {item_id} not found")))?;

    // A locked item keeps its metadata and artwork; locked fields keep their values.
    let locks = state.db.get_item_locks(&item.id).await?;
    if locks.is_locked {
        return Ok(());
    }
    let original = item.clone();

    if opts.replace_images {
        clear_cached_visuals(state, &item.id, None).await;
    }
    refresh_local(state, &mut item, opts.full_refresh, opts.replace_images).await;

    let kind = ItemKind::parse(&item.item_type)
        .filter(|k| matches!(k, ItemKind::Series | ItemKind::Season | ItemKind::Episode | ItemKind::Movie));
    // The provider cast that became the item's, for the people's provider ids.
    let mut cast: Option<Vec<PersonInfo>> = None;
    if let (Some(kind), Some(library)) = (kind, state.db.get_library(&item.library_id).await?) {
        let series = match &item.series_id {
            Some(id) if kind != ItemKind::Series => state.db.get_item_by_id(id).await?,
            _ => None,
        };
        let language = state.db.get_config("metadata_language").await?.unwrap_or_else(|| "en".into());
        let mut online = Online::new(state, language);
        cast = refresh_metadata(&mut online, &library, kind, &mut item, series.as_ref(), opts.full_refresh).await;
        refresh_images(&mut online, &library, kind, &item, series.as_ref(), opts.replace_images).await;

        // Replacing a series' images replaces its seasons' too.
        if kind == ItemKind::Series && opts.replace_images {
            let (seasons, _) = state
                .db
                .query_items(&ItemQuery {
                    series_id: Some(item.id.clone()),
                    include_item_types: vec!["Season".to_string()],
                    ..Default::default()
                })
                .await?;
            for season in seasons {
                if state.db.get_item_locks(&season.id).await?.is_locked {
                    continue;
                }
                clear_cached_visuals(state, &season.id, None).await;
                refresh_images(&mut online, &library, ItemKind::Season, &season, Some(&item), true).await;
            }
        }
    }

    // Pre-cache Cast & Crew portraits on disk so detail pages serve them from 'self'
    if item.people_json != "[]" {
        let people: Vec<jf_metadata::TvMazeCastMember> =
            serde_json::from_str(&item.people_json).unwrap_or_default();
        for p in people.iter().take(12) {
            if let Some(ref url) = p.image_url {
                let _ = crate::routes::images::ensure_cached_person_image(state, url).await;
            }
        }
    }

    locks.restore_locked(&mut item, &original);
    item.date_modified = Utc::now().to_rfc3339();
    state.db.upsert_item(&item).await?;
    // The provider's ids belong to its cast, by position: a locked cast was kept instead.
    let ids: Vec<_> = if locks.is_field_locked("Cast") {
        Vec::new()
    } else {
        cast.unwrap_or_default().into_iter().map(|p| p.provider_ids).collect()
    };
    state.db.link_item_people(&item, &ids).await?;
    crate::segments::extract::refresh_item(state, &item).await;

    if item.item_type == "Series" {
        let language = state.db.get_config("metadata_language").await?.unwrap_or_else(|| "en".into());
        match crate::missing::refresh_missing(state, &item, &language).await {
            Ok(Some(s)) => tracing::debug!(series = %item.id, added = s.added, removed = s.removed, "missing episodes updated"),
            Ok(None) => {}
            Err(e) => tracing::warn!(series = %item.id, error = %e, "missing episodes not updated"),
        }
    }
    Ok(())
}

/// Asks the active plugins that know people about a person: the first answer fills the
/// biography, birth and death dates and birthplace (replacing them on a full refresh), later ones
/// fill what is still empty, ids are added; then a photo, when the person has none (or images
/// are replaced). The person's name, their key, is never changed.
pub async fn refresh_person(state: &AppState, person_id: &str, opts: RefreshOptions) -> Result<(), ApiError> {
    let mut person = state
        .db
        .get_person(person_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Person {person_id} not found")))?;
    state.db.mark_person_refreshed(&person.id).await?;
    let language = state.db.get_config("metadata_language").await?.unwrap_or_else(|| "en".into());
    let plugins = state.plugins.active().await;
    let lookup = |p: &jf_db::PersonRow| Lookup { name: p.name.clone(), provider_ids: p.provider_ids(), ..Default::default() };

    let mut first = true;
    for plugin in plugins.iter().filter(|p| p.supports(Capability::Metadata, ItemKind::Person)) {
        let params = GetParams { kind: ItemKind::Person, lookup: lookup(&person), language: language.clone() };
        let meta = match state.plugins.get_metadata(&plugin.id, params).await {
            Ok(Some(meta)) => meta,
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(plugin = %plugin.name, person = %person.id, error = %e, "person metadata failed");
                continue;
            }
        };
        let replace = first && opts.full_refresh;
        fill(&mut person.overview, &meta.overview, replace);
        fill(&mut person.birth_date, &meta.premiere_date, replace);
        fill(&mut person.death_date, &meta.end_date, replace);
        fill_list(&mut person.production_locations_json, &meta.production_locations, replace);
        let mut ids = meta.provider_ids.clone();
        ids.extend(person.provider_ids());
        person.provider_ids_json = serde_json::to_string(&ids).unwrap_or_else(|_| "{}".into());
        first = false;
    }

    if person.primary_image_path.is_none() || opts.replace_images {
        let mut by_provider: Vec<(String, Vec<RemoteImage>)> = Vec::new();
        for (provider, image) in person_remote_images(state, &person, &language).await {
            match by_provider.iter_mut().find(|(p, _)| *p == provider) {
                Some((_, images)) => images.push(image),
                None => by_provider.push((provider, vec![image])),
            }
        }
        for (provider, images) in by_provider {
            let Some(image) = best_image(&images, ImageType::Primary, &language) else { continue };
            match state.image_fetcher.fetch(&image.url).await {
                Ok(bytes) => {
                    if let Some(path) = store_person_photo(state, &person.id, &bytes).await {
                        person.primary_image_path = Some(path);
                        break;
                    }
                }
                Err(e) => tracing::warn!(provider = %provider, person = %person.id, error = %e, "person photo not downloaded"),
            }
        }
    }
    state.db.update_person_metadata(&person).await?;
    Ok(())
}

/// The photos the active plugins that know people offer for the person, with each plugin's
/// provider name.
pub async fn person_remote_images(state: &AppState, person: &jf_db::PersonRow, language: &str) -> Vec<(String, RemoteImage)> {
    let mut out = Vec::new();
    for plugin in state.plugins.active().await.iter().filter(|p| p.supports(Capability::Images, ItemKind::Person)) {
        let params = ImagesParams {
            kind: ItemKind::Person,
            lookup: Lookup { name: person.name.clone(), provider_ids: person.provider_ids(), ..Default::default() },
            language: language.to_owned(),
            types: vec![ImageType::Primary],
        };
        match state.plugins.list_images(&plugin.id, params).await {
            Ok(images) => out.extend(
                images.into_iter().filter(|i| i.image_type == ImageType::Primary).map(|i| (plugin.provider_name.clone(), i)),
            ),
            Err(e) => tracing::warn!(plugin = %plugin.name, person = %person.id, error = %e, "person images failed"),
        }
    }
    out
}

/// Stores a person's photo; returns its path.
pub(crate) async fn store_person_photo(state: &AppState, person_id: &str, bytes: &[u8]) -> Option<String> {
    let dir = state.data_dir.join("people");
    let path = dir.join(format!("person-{person_id}.jpg"));
    (tokio::fs::create_dir_all(&dir).await.is_ok() && tokio::fs::write(&path, bytes).await.is_ok())
        .then(|| path.to_string_lossy().to_string())
}

/// Local data: the NFO next to the file, a probe of the file, local images and a thumbnail.
async fn refresh_local(state: &AppState, item: &mut ItemRow, full_refresh: bool, replace_images: bool) {
    // Re-read local NFO, local artwork, and native FFmpeg probe if item has a file path
    if let Some(ref path_str) = item.path
        && let Ok(path) = state.resolve_media_file(path_str)
    {
        let path = path.as_path();
        if path.is_file() {
            if let Some(nfo) = path
                .with_extension("nfo")
                .exists()
                .then(|| parse_nfo_file(&path.with_extension("nfo")))
                .flatten()
            {
                if full_refresh || item.overview.is_none() {
                    item.overview = nfo.overview.or_else(|| item.overview.take());
                }
                if full_refresh || item.production_year.is_none() {
                    item.production_year = nfo.year.or(item.production_year);
                }
                if full_refresh || item.community_rating.is_none() {
                    item.community_rating = nfo.community_rating.or(item.community_rating);
                }
                if !nfo.genres.is_empty() && (full_refresh || item.genres_json == "[]") {
                    item.genres_json =
                        serde_json::to_string(&nfo.genres).unwrap_or_else(|_| "[]".into());
                }
            }
            if let Some(probe) = jf_media::probe_file(path).await {
                if probe.runtime_ticks.is_some() {
                    item.runtime_ticks = probe.runtime_ticks;
                }
                if !probe.streams.is_empty() {
                    item.media_streams_json =
                        serde_json::to_string(&probe.streams).unwrap_or_else(|_| "[]".into());
                }
                if !probe.chapters.is_empty() {
                    item.chapters_json =
                        serde_json::to_string(&probe.chapters).unwrap_or_else(|_| "[]".into());
                }
            }
            for img in discover_file_images(path) {
                let _ = state
                    .db
                    .upsert_item_image(&item.id, &img.image_type, &img.path.to_string_lossy())
                    .await;
            }
            if let Some(parent) = path.parent()
                && item.item_type == "Movie"
            {
                for img in discover_dir_images(parent) {
                    let _ = state
                        .db
                        .upsert_item_image(&item.id, &img.image_type, &img.path.to_string_lossy())
                        .await;
                }
            }
            let thumb_path = state.data_dir.join("thumbs").join(format!("{}.jpg", item.id));
            if (replace_images || !thumb_path.is_file())
                && matches!(item.item_type.as_str(), "Movie" | "Episode")
            {
                let _ = jf_media::extract_thumbnail_jpeg(path, &thumb_path).await;
            }
        }
    }
}

/// Online providers for one refresh. Built-in results are fetched once and reused for metadata
/// and images; plugin image lists likewise.
struct Online<'a> {
    state: &'a AppState,
    language: String,
    tmdb: TmdbProvider,
    tvmaze: TvMazeProvider,
    tmdb_result: Option<Option<TmdbMediaMetadata>>,
    tvmaze_result: Option<Option<TvMazeShowMetadata>>,
    plugin_images: Vec<(String, Vec<RemoteImage>)>,
}

impl<'a> Online<'a> {
    fn new(state: &'a AppState, language: String) -> Self {
        Online {
            state,
            language,
            tmdb: TmdbProvider::with_optional_key(state.tmdb_api_key.as_deref()),
            tvmaze: TvMazeProvider::new(),
            tmdb_result: None,
            tvmaze_result: None,
            plugin_images: Vec::new(),
        }
    }

    /// TheMovieDb's record for the movie, or for the series of a series or season.
    async fn tmdb(&mut self, item: &ItemRow, series: Option<&ItemRow>) -> Option<TmdbMediaMetadata> {
        if self.tmdb_result.is_none() {
            let found = if item.item_type == "Movie" {
                self.tmdb.fetch_movie_with_hint(&item.name, item.production_year, item.path.as_deref()).await
            } else {
                let show = series.unwrap_or(item);
                let name = item.series_name.clone().filter(|_| series.is_some()).unwrap_or_else(|| show.name.clone());
                self.tmdb.fetch_series_with_hint(&name, show.production_year, show.path.as_deref()).await
            };
            self.tmdb_result = Some(found);
        }
        self.tmdb_result.clone().flatten()
    }

    /// TVMaze's record for the series of a series or season.
    async fn tvmaze(&mut self, item: &ItemRow, series: Option<&ItemRow>) -> Option<TvMazeShowMetadata> {
        if self.tvmaze_result.is_none() {
            let name = series.map(|s| s.name.clone()).unwrap_or_else(|| item.name.clone());
            self.tvmaze_result = Some(self.tvmaze.fetch_show(&name).await);
        }
        self.tvmaze_result.clone().flatten()
    }

    /// The plugin's images for the item (asked once per refresh and item).
    async fn plugin_images(&mut self, plugin: &str, kind: ItemKind, item: &ItemRow, series: Option<&ItemRow>) -> Vec<RemoteImage> {
        let key = format!("{plugin}/{}", item.id);
        if let Some((_, images)) = self.plugin_images.iter().find(|(k, _)| *k == key) {
            return images.clone();
        }
        let params = ImagesParams {
            kind,
            lookup: lookup_for(item, series),
            language: self.language.clone(),
            types: vec![ImageType::Primary, ImageType::Backdrop],
        };
        let images = match self.state.plugins.list_images(plugin, params).await {
            Ok(images) => images,
            Err(e) => {
                debug!(plugin, item = %item.id, error = %e, "plugin images failed");
                Vec::new()
            }
        };
        self.plugin_images.push((key, images.clone()));
        images
    }

    /// What one metadata source knows about the item, if anything.
    async fn metadata(&mut self, source: &Source, kind: ItemKind, item: &ItemRow, series: Option<&ItemRow>) -> Option<ItemMetadata> {
        match &source.id {
            // Built-in providers give series and movie details; seasons only get posters.
            SourceId::Builtin(Builtin::Tmdb) if kind != ItemKind::Season => {
                self.tmdb(item, series).await.map(|m| tmdb_to_item_metadata(&m))
            }
            SourceId::Builtin(Builtin::TvMaze) if kind == ItemKind::Series => {
                self.tvmaze(item, series).await.map(|m| tvmaze_to_item_metadata(&m))
            }
            SourceId::Builtin(_) => None,
            SourceId::Plugin(plugin) => {
                let params = GetParams { kind, lookup: lookup_for(item, series), language: self.language.clone() };
                match self.state.plugins.get_metadata(plugin, params).await {
                    Ok(found) => found,
                    Err(e) => {
                        debug!(plugin, item = %item.id, error = %e, "plugin metadata failed");
                        None
                    }
                }
            }
        }
    }

    /// The URL one image source offers for the item, if any.
    async fn image_url(&mut self, source: &Source, kind: ItemKind, image_type: ImageType, item: &ItemRow, series: Option<&ItemRow>) -> Option<String> {
        let season = if kind == ItemKind::Season { item.index_number } else { None };
        match &source.id {
            SourceId::Builtin(Builtin::Tmdb) => {
                let m = self.tmdb(item, series).await?;
                match image_type {
                    ImageType::Primary => season.and_then(|n| m.season_posters.get(&n).cloned()).or(m.poster_url),
                    ImageType::Backdrop if kind != ItemKind::Season => m.backdrop_url,
                    _ => None,
                }
            }
            SourceId::Builtin(Builtin::TvMaze) if image_type == ImageType::Primary => {
                let m = self.tvmaze(item, series).await?;
                season.and_then(|n| m.season_posters.get(&n).cloned()).or(m.poster_url)
            }
            SourceId::Builtin(_) => None,
            SourceId::Plugin(plugin) => {
                let images = self.plugin_images(plugin, kind, item, series).await;
                best_image(&images, image_type, &self.language).map(|i| i.url.clone())
            }
        }
    }
}

/// Asks the metadata sources in library order: the first that knows the item sets its name and
/// fills the fields (replacing them on a full refresh); later ones only fill empty fields.
async fn refresh_metadata(
    online: &mut Online<'_>,
    library: &LibraryRow,
    kind: ItemKind,
    item: &mut ItemRow,
    series: Option<&ItemRow>,
    full_refresh: bool,
) -> Option<Vec<PersonInfo>> {
    let mut first = true;
    let mut cast = None;
    for source in providers::metadata_sources(online.state, library, kind).await {
        let Some(meta) = online.metadata(&source, kind, item, series).await else { continue };
        if first {
            apply_name(item, &meta);
        }
        if merge_metadata(item, &meta, first && full_refresh) {
            cast = Some(meta.people.clone());
        }
        first = false;
    }
    cast
}

/// For each image type the item lacks (or all, when replacing), the first image source in
/// library order whose image downloads.
async fn refresh_images(
    online: &mut Online<'_>,
    library: &LibraryRow,
    kind: ItemKind,
    item: &ItemRow,
    series: Option<&ItemRow>,
    replace: bool,
) {
    let state = online.state;
    let existing = state.db.get_item_images(&item.id).await.unwrap_or_default();
    let types: &[ImageType] = match kind {
        ItemKind::Season | ItemKind::Episode => &[ImageType::Primary],
        _ => &[ImageType::Primary, ImageType::Backdrop],
    };
    let sources = providers::image_sources(state, library, kind).await;
    for &image_type in types {
        // A grabbed frame stays only until a provider ranked before the Screen Grabber has one.
        if !replace
            && existing
                .iter()
                .any(|i| i.image_type.eq_ignore_ascii_case(image_type.as_str()) && !i.is_screen_grab())
        {
            continue;
        }
        for source in &sources {
            if source.id == SourceId::Builtin(Builtin::ScreenGrabber) {
                // Episodes only: a listed grab would keep a movie from getting its poster from
                // the providers when it is first shown (see `crate::screen_grab`).
                if image_type == ImageType::Primary
                    && kind == ItemKind::Episode
                    && crate::screen_grab::register(state, item).await
                {
                    break;
                }
                continue;
            }
            let Some(url) = online.image_url(source, kind, image_type, item, series).await else { continue };
            match state.image_fetcher.fetch(&url).await {
                Ok(bytes) => {
                    store_image(state, &item.id, image_type, &bytes).await;
                    break;
                }
                Err(e) => debug!(provider = %source.name, item = %item.id, error = %e, "image not downloaded"),
            }
        }
    }
}

/// Writes a downloaded image where refresh has always kept them and records it.
/// Stores downloaded image bytes as the item's image of `image_type` (replacing it).
pub(crate) async fn store_image(state: &AppState, item_id: &str, image_type: ImageType, bytes: &[u8]) -> bool {
    let (dir, file) = match image_type {
        ImageType::Backdrop => ("backdrops", format!("{item_id}.jpg")),
        ImageType::Primary => ("posters", format!("{item_id}.jpg")),
        other => ("posters", format!("{item_id}_{}.jpg", other.as_str().to_ascii_lowercase())),
    };
    let dir = state.data_dir.join(dir);
    let _ = tokio::fs::create_dir_all(&dir).await;
    let path = dir.join(file);
    tokio::fs::write(&path, bytes).await.is_ok()
        && state.db.upsert_item_image(item_id, image_type.as_str(), &path.to_string_lossy()).await.is_ok()
}

/// Every image the item's enabled image providers offer, in provider order, with the
/// provider's name: TheMovieDb's and TVMaze's poster and backdrop, and the plugins' lists.
pub async fn remote_images(state: &AppState, item: &ItemRow) -> Result<Vec<(String, RemoteImage)>, ApiError> {
    let Some(kind) = ItemKind::parse(&item.item_type) else { return Ok(Vec::new()) };
    let Some(library) = state.db.get_library(&item.library_id).await? else { return Ok(Vec::new()) };
    let series = match &item.series_id {
        Some(id) if kind != ItemKind::Series => state.db.get_item_by_id(id).await?,
        _ => None,
    };
    let language = state.db.get_config("metadata_language").await?.unwrap_or_else(|| "en".into());
    let mut online = Online::new(state, language);
    let mut out = Vec::new();
    for source in providers::image_sources(state, &library, kind).await {
        match &source.id {
            SourceId::Builtin(Builtin::Tmdb | Builtin::TvMaze) => {
                for image_type in [ImageType::Primary, ImageType::Backdrop] {
                    if let Some(url) = online.image_url(&source, kind, image_type, item, series.as_ref()).await {
                        out.push((source.name.clone(), RemoteImage { image_type, url, ..Default::default() }));
                    }
                }
            }
            SourceId::Builtin(_) => {}
            SourceId::Plugin(id) => {
                for image in online.plugin_images(id, kind, item, series.as_ref()).await {
                    out.push((source.name.clone(), image));
                }
            }
        }
    }
    Ok(out)
}

/// The image of `image_type` to use: the metadata language first, then images without a
/// language, then any; within those the highest rated, then the most voted.
pub fn best_image<'a>(images: &'a [RemoteImage], image_type: ImageType, language: &str) -> Option<&'a RemoteImage> {
    let rank = |i: &RemoteImage| match i.language.as_deref() {
        Some(l) if l.eq_ignore_ascii_case(language) => 0,
        None | Some("") => 1,
        Some(_) => 2,
    };
    images.iter().filter(|i| i.image_type == image_type).min_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then(b.community_rating.unwrap_or(0.0).total_cmp(&a.community_rating.unwrap_or(0.0)))
            .then(b.vote_count.unwrap_or(0).cmp(&a.vote_count.unwrap_or(0)))
    })
}

/// What the server knows about the item, for a plugin: the file name only, never a directory.
pub fn lookup_for(item: &ItemRow, series: Option<&ItemRow>) -> Lookup {
    Lookup {
        name: item.name.clone(),
        original_title: item.original_title.clone(),
        year: item.production_year,
        provider_ids: item.provider_ids(),
        path: item
            .path
            .as_deref()
            .and_then(|p| FsPath::new(p).file_name())
            .map(|n| n.to_string_lossy().into_owned()),
        index_number: item.index_number,
        parent_index_number: item.parent_index_number,
        premiere_date: item.premiere_date.clone(),
        series: series.map(|s| SeriesRef {
            name: s.name.clone(),
            year: s.production_year,
            provider_ids: s.provider_ids(),
            display_order: s.display_order.clone(),
        }),
    }
}

/// The first provider that knows the item names it: the scanner names items after their files on
/// every scan, so a provider's name could not otherwise stick.
fn apply_name(item: &mut ItemRow, meta: &ItemMetadata) {
    if let Some(name) = meta.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        item.name = name.to_owned();
        item.sort_name = meta
            .sort_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(make_sort_name)
            .unwrap_or_else(|| make_sort_name(name));
    }
}

fn fill<T: Clone>(field: &mut Option<T>, value: &Option<T>, replace: bool) {
    if value.is_some() && (replace || field.is_none()) {
        field.clone_from(value);
    }
}

fn fill_list(field: &mut String, value: &[String], replace: bool) {
    let empty = serde_json::from_str::<Vec<serde_json::Value>>(field).map(|v| v.is_empty()).unwrap_or(true);
    if !value.is_empty() && (replace || empty) {
        *field = serde_json::to_string(value).unwrap_or_else(|_| "[]".into());
    }
}

/// Merges a provider's metadata into the item. With `replace`, fields the provider has values for
/// are replaced; otherwise only empty fields are filled. Provider ids are always merged, keeping
/// the item's own value for a key both have. The runtime of a file is never replaced.
/// Returns whether the provider's cast became the item's cast.
pub fn merge_metadata(item: &mut ItemRow, meta: &ItemMetadata, replace: bool) -> bool {
    fill(&mut item.original_title, &meta.original_title, replace);
    fill(&mut item.overview, &meta.overview, replace);
    fill(&mut item.tagline, &meta.tagline, replace);
    fill(&mut item.production_year, &meta.production_year, replace);
    fill(&mut item.premiere_date, &meta.premiere_date, replace);
    fill(&mut item.end_date, &meta.end_date, replace);
    fill(&mut item.status, &meta.status, replace);
    fill(&mut item.air_time, &meta.air_time, replace);
    fill(&mut item.runtime_ticks, &meta.runtime_ticks, false);
    fill(&mut item.official_rating, &meta.official_rating, replace);
    fill(&mut item.community_rating, &meta.community_rating, replace);
    fill(&mut item.airs_before_season_number, &meta.airs_before_season_number, replace);
    fill(&mut item.airs_before_episode_number, &meta.airs_before_episode_number, replace);
    fill(&mut item.airs_after_season_number, &meta.airs_after_season_number, replace);
    fill_list(&mut item.genres_json, &meta.genres, replace);
    fill_list(&mut item.studios_json, &meta.studios, replace);
    fill_list(&mut item.tags_json, &meta.tags, replace);
    fill_list(&mut item.production_locations_json, &meta.production_locations, replace);
    fill_list(&mut item.air_days_json, &meta.air_days, replace);
    let people_empty = serde_json::from_str::<Vec<serde_json::Value>>(&item.people_json).map(|v| v.is_empty()).unwrap_or(true);
    let took_cast = !meta.people.is_empty() && (replace || people_empty);
    if took_cast {
        let cast: Vec<TvMazeCastMember> = meta.people.iter().map(person_to_cast).collect();
        item.people_json = serde_json::to_string(&cast).unwrap_or_else(|_| "[]".into());
    }
    let mut ids = meta.provider_ids.clone();
    ids.extend(item.provider_ids());
    item.set_provider_ids(&ids);
    took_cast
}

fn person_to_cast(p: &PersonInfo) -> TvMazeCastMember {
    TvMazeCastMember {
        name: p.name.clone(),
        role: p.role.clone(),
        person_type: p.kind.as_str().to_owned(),
        image_url: p.image_url.clone(),
    }
}

fn cast_to_person(c: &TvMazeCastMember) -> PersonInfo {
    PersonInfo {
        name: c.name.clone(),
        role: c.role.clone(),
        kind: person_kind(&c.person_type),
        image_url: c.image_url.clone(),
        ..Default::default()
    }
}

fn person_kind(s: &str) -> PersonKind {
    match s {
        "GuestStar" => PersonKind::GuestStar,
        "Director" => PersonKind::Director,
        "Writer" => PersonKind::Writer,
        "Producer" => PersonKind::Producer,
        _ => PersonKind::Actor,
    }
}

/// TheMovieDb's record as provider metadata.
pub fn tmdb_to_item_metadata(m: &TmdbMediaMetadata) -> ItemMetadata {
    ItemMetadata {
        name: Some(m.name.clone()).filter(|n| !n.is_empty()),
        overview: m.overview.clone(),
        production_year: m.production_year,
        community_rating: m.rating,
        genres: m.genres.clone(),
        studios: m.studios.clone(),
        people: m.cast.iter().map(cast_to_person).collect(),
        ..Default::default()
    }
}

/// TVMaze's record as provider metadata.
pub fn tvmaze_to_item_metadata(m: &TvMazeShowMetadata) -> ItemMetadata {
    ItemMetadata {
        name: Some(m.name.clone()).filter(|n| !n.is_empty()),
        overview: m.overview.clone(),
        production_year: m.premiered_year,
        community_rating: m.rating,
        genres: m.genres.clone(),
        studios: m.studio.iter().cloned().collect(),
        people: m.cast.iter().map(cast_to_person).collect(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> ItemRow {
        ItemRow { id: "e1".into(), item_type: "Episode".into(), name: "Episode 1".into(), ..Default::default() }
    }

    fn meta(overview: &str) -> ItemMetadata {
        ItemMetadata { overview: Some(overview.into()), ..Default::default() }
    }

    #[test]
    fn later_sources_only_fill_empty_fields() {
        let mut row = item();
        row.set_provider_ids(&[("Tvdb".to_string(), "1".to_string())].into());
        let first = ItemMetadata {
            overview: Some("First".into()),
            provider_ids: [("Tvdb".to_string(), "999".to_string())].into(),
            ..Default::default()
        };
        merge_metadata(&mut row, &first, false);
        let second = ItemMetadata {
            overview: Some("Second".into()),
            genres: vec!["Drama".into()],
            community_rating: Some(7.5),
            provider_ids: [("Imdb".to_string(), "tt1".to_string())].into(),
            ..Default::default()
        };
        merge_metadata(&mut row, &second, false);
        assert_eq!(row.overview.as_deref(), Some("First"));
        assert_eq!(row.genres(), ["Drama"]);
        assert_eq!(row.community_rating, Some(7.5));
        let ids = row.provider_ids();
        assert_eq!(ids.get("Tvdb").map(String::as_str), Some("1"), "existing keys win");
        assert_eq!(ids.get("Imdb").map(String::as_str), Some("tt1"));
    }

    #[test]
    fn full_refresh_replaces_fields() {
        let mut row = item();
        row.overview = Some("Old".into());
        row.genres_json = r#"["Old"]"#.into();
        row.runtime_ticks = Some(100);
        let m = ItemMetadata {
            overview: Some("New".into()),
            genres: vec!["New".into()],
            runtime_ticks: Some(5),
            tagline: Some("Line".into()),
            ..Default::default()
        };
        merge_metadata(&mut row, &m, true);
        assert_eq!(row.overview.as_deref(), Some("New"));
        assert_eq!(row.genres(), ["New"]);
        assert_eq!(row.tagline.as_deref(), Some("Line"));
        assert_eq!(row.runtime_ticks, Some(100), "the file's own runtime is kept");
        // A field the provider leaves out is not cleared.
        merge_metadata(&mut row, &ItemMetadata::default(), true);
        assert_eq!(row.overview.as_deref(), Some("New"));
        let _ = meta("x");
    }

    #[test]
    fn people_are_stored_with_their_type() {
        let mut row = item();
        let m = ItemMetadata {
            people: vec![PersonInfo { name: "Sam".into(), role: Some("Hero".into()), kind: PersonKind::GuestStar, ..Default::default() }],
            ..Default::default()
        };
        merge_metadata(&mut row, &m, false);
        let people: Vec<serde_json::Value> = serde_json::from_str(&row.people_json).unwrap();
        assert_eq!(people[0]["Name"], "Sam");
        assert_eq!(people[0]["Role"], "Hero");
        assert_eq!(people[0]["Type"], "GuestStar");
    }

    #[test]
    fn lookup_uses_the_file_name_and_the_series() {
        let mut series = ItemRow { id: "s1".into(), item_type: "Series".into(), name: "Show".into(), production_year: Some(2001), display_order: Some("dvd".into()), ..Default::default() };
        series.set_provider_ids(&[("Tvdb".to_string(), "7".to_string())].into());
        let mut ep = item();
        ep.path = Some("/media/Show (2001)/Season 01/Show - S01E01.mkv".into());
        ep.index_number = Some(1);
        ep.parent_index_number = Some(1);
        let l = lookup_for(&ep, Some(&series));
        assert_eq!(l.path.as_deref(), Some("Show - S01E01.mkv"));
        assert_eq!(l.index_number, Some(1));
        let s = l.series.unwrap();
        assert_eq!(s.name, "Show");
        assert_eq!(s.display_order.as_deref(), Some("dvd"));
        assert_eq!(s.provider_ids.get("Tvdb").map(String::as_str), Some("7"));
    }

    #[test]
    fn best_image_prefers_the_language_then_rating() {
        let img = |lang: Option<&str>, rating: f64, votes: u32, url: &str| RemoteImage {
            image_type: ImageType::Primary,
            url: url.into(),
            language: lang.map(str::to_owned),
            community_rating: Some(rating),
            vote_count: Some(votes),
            ..Default::default()
        };
        let images = vec![
            img(Some("de"), 9.0, 50, "de"),
            img(None, 8.0, 10, "none"),
            img(Some("en"), 6.0, 5, "en-low"),
            img(Some("en"), 6.0, 9, "en-more-votes"),
        ];
        assert_eq!(best_image(&images, ImageType::Primary, "en").unwrap().url, "en-more-votes");
        assert_eq!(best_image(&images, ImageType::Primary, "fr").unwrap().url, "none");
        assert!(best_image(&images, ImageType::Backdrop, "en").is_none());
    }
}
