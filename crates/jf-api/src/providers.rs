//! Metadata and image providers: the built-in ones and the active plugins', and each library's
//! order of them.

use jf_db::LibraryRow;
use jf_plugin_sdk::{Capability, ItemKind};
use serde::{Deserialize, Serialize};

use crate::state::AppState;

/// Providers built into the server. Names follow Jellyfin's, so stored orders look familiar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    /// Local `.nfo` files: always read first, never listed.
    Nfo,
    Tmdb,
    TvMaze,
    MusicBrainz,
    EmbeddedImages,
    ScreenGrabber,
}

impl Builtin {
    pub const ALL: [Builtin; 6] = [
        Builtin::Nfo,
        Builtin::Tmdb,
        Builtin::TvMaze,
        Builtin::MusicBrainz,
        Builtin::EmbeddedImages,
        Builtin::ScreenGrabber,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Builtin::Nfo => "Nfo",
            Builtin::Tmdb => "TheMovieDb",
            Builtin::TvMaze => "TVMaze",
            Builtin::MusicBrainz => "MusicBrainz",
            Builtin::EmbeddedImages => "Embedded Image Extractor",
            Builtin::ScreenGrabber => "Screen Grabber",
        }
    }

    /// The item kinds it provides for. MusicBrainz serves music items, which are not plugin kinds.
    pub fn kinds(self) -> &'static [ItemKind] {
        use ItemKind::*;
        match self {
            Builtin::Nfo => &[Series, Season, Episode, Movie],
            // Seasons: posters only (they give no season details).
            Builtin::Tmdb => &[Movie, Series, Season],
            Builtin::TvMaze => &[Series, Season],
            Builtin::MusicBrainz => &[],
            Builtin::EmbeddedImages | Builtin::ScreenGrabber => &[Movie, Episode],
        }
    }

    fn is_metadata(self) -> bool {
        matches!(self, Builtin::Tmdb | Builtin::TvMaze | Builtin::MusicBrainz)
    }

    fn is_images(self) -> bool {
        matches!(self, Builtin::Tmdb | Builtin::TvMaze | Builtin::EmbeddedImages | Builtin::ScreenGrabber)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceId {
    Builtin(Builtin),
    /// A plugin, by normalized id.
    Plugin(String),
}

/// A provider a refresh can ask.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub id: SourceId,
    pub name: String,
    pub kinds: Vec<ItemKind>,
}

impl Source {
    pub fn builtin(b: Builtin) -> Source {
        Source { id: SourceId::Builtin(b), name: b.name().to_owned(), kinds: b.kinds().to_vec() }
    }
}

/// The library's options the server keeps, stored as JSON in `libraries.options_json`: the
/// providers and the trickplay switches.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[derive(utoipa::ToSchema)]
pub struct ProviderOptions {
    pub metadata_fetcher_order: Vec<String>,
    pub disabled_metadata_fetchers: Vec<String>,
    pub image_fetcher_order: Vec<String>,
    pub disabled_image_fetchers: Vec<String>,
    #[serde(flatten)]
    pub trickplay: crate::trickplay::LibraryTrickplay,
}

impl ProviderOptions {
    pub fn from_library(library: &LibraryRow) -> ProviderOptions {
        serde_json::from_str(&library.options_json).unwrap_or_default()
    }

    /// The library's stored options with the options `update` names replaced: a client may send
    /// only some of them, as the web client's provider editor does.
    pub fn merged(library: &LibraryRow, update: serde_json::Map<String, serde_json::Value>) -> Result<ProviderOptions, String> {
        let mut stored: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&library.options_json).unwrap_or_default();
        stored.extend(update);
        serde_json::from_value(serde_json::Value::Object(stored)).map_err(|e| format!("Invalid library options: {e}"))
    }
}

/// `(provider name, kinds)` of the plugins with this capability.
type PluginNames = [(String, Vec<ItemKind>)];

fn plugins_for<'a>(plugins: &'a PluginNames, kinds: &'a [ItemKind]) -> impl Iterator<Item = String> + 'a {
    plugins
        .iter()
        .filter(move |(_, k)| kinds.iter().any(|kind| k.contains(kind)))
        .map(|(name, _)| name.clone())
}

fn names(builtins: &[Builtin]) -> impl Iterator<Item = String> + '_ {
    builtins.iter().map(|b| b.name().to_owned())
}

/// The metadata order a library starts with: for TV, plugins that know series first, then
/// TheMovieDb and TVMaze; for movies, TheMovieDb first, then plugins that know movies; for music,
/// MusicBrainz. Nfo is always read and not listed.
pub fn default_metadata_order(collection_type: &str, plugins: &PluginNames) -> Vec<String> {
    use ItemKind::*;
    match collection_type {
        "tvshows" => plugins_for(plugins, &[Series]).chain(names(&[Builtin::Tmdb, Builtin::TvMaze])).collect(),
        "movies" => names(&[Builtin::Tmdb]).chain(plugins_for(plugins, &[Movie])).collect(),
        "music" => names(&[Builtin::MusicBrainz]).collect(),
        _ => names(&[Builtin::Tmdb])
            .chain(plugins_for(plugins, &[Movie, Series]))
            .chain(names(&[Builtin::TvMaze]))
            .collect(),
    }
}

/// The image order a library starts with: like [`default_metadata_order`], with the images
/// embedded in files and frames grabbed from videos last.
pub fn default_image_order(collection_type: &str, plugins: &PluginNames) -> Vec<String> {
    use ItemKind::*;
    let local = [Builtin::EmbeddedImages, Builtin::ScreenGrabber];
    match collection_type {
        "tvshows" => plugins_for(plugins, &[Series])
            .chain(names(&[Builtin::Tmdb, Builtin::TvMaze]))
            .chain(names(&local))
            .collect(),
        "movies" => names(&[Builtin::Tmdb]).chain(plugins_for(plugins, &[Movie])).chain(names(&local)).collect(),
        "music" => names(&[Builtin::EmbeddedImages]).collect(),
        _ => names(&[Builtin::Tmdb])
            .chain(plugins_for(plugins, &[Movie, Series]))
            .chain(names(&[Builtin::TvMaze]))
            .chain(names(&local))
            .collect(),
    }
}

/// The stored order with providers that are no longer available dropped and new ones appended in
/// their default order (so a newly installed plugin shows up).
pub fn effective_order(stored: &[String], defaults: &[String]) -> Vec<String> {
    let mut out: Vec<String> = stored.iter().filter(|n| defaults.contains(n)).cloned().collect();
    out.dedup();
    out.extend(defaults.iter().filter(|n| !out.contains(n)).cloned().collect::<Vec<_>>());
    out
}

/// The providers to ask for an item of `kind`, in `order`, without the disabled ones.
pub fn select_sources(order: &[String], disabled: &[String], available: &[Source], kind: ItemKind) -> Vec<Source> {
    order
        .iter()
        .filter(|name| !disabled.contains(name))
        .filter_map(|name| available.iter().find(|s| &s.name == name))
        .filter(|s| s.kinds.contains(&kind))
        .cloned()
        .collect()
}

/// What the server can offer a library: its built-in providers and the running plugins with the
/// capability, plus their default order.
pub struct Available {
    pub sources: Vec<Source>,
    pub default_order: Vec<String>,
}

async fn available(state: &AppState, collection_type: &str, images: bool) -> Available {
    let capability = if images { Capability::Images } else { Capability::Metadata };
    let plugins: Vec<Source> = state
        .plugins
        .active()
        .await
        .into_iter()
        .filter(|p| p.capabilities.contains(&capability))
        // A plugin may not take a built-in provider's name.
        .filter(|p| !Builtin::ALL.iter().any(|b| b.name() == p.provider_name))
        .map(|p| Source { id: SourceId::Plugin(p.id.clone()), name: p.provider_name.clone(), kinds: p.manifest.kinds.clone() })
        .collect();
    let plugin_names: Vec<(String, Vec<ItemKind>)> = plugins.iter().map(|p| (p.name.clone(), p.kinds.clone())).collect();
    let default_order = if images {
        default_image_order(collection_type, &plugin_names)
    } else {
        default_metadata_order(collection_type, &plugin_names)
    };
    let builtins = Builtin::ALL
        .into_iter()
        .filter(|b| if images { b.is_images() } else { b.is_metadata() })
        .map(Source::builtin);
    let sources = builtins.chain(plugins).filter(|s| default_order.contains(&s.name)).collect();
    Available { sources, default_order }
}

/// Metadata providers available for libraries of `collection_type`, in their default order.
pub async fn available_metadata(state: &AppState, collection_type: &str) -> Available {
    available(state, collection_type, false).await
}

/// Image providers available for libraries of `collection_type`, in their default order.
pub async fn available_images(state: &AppState, collection_type: &str) -> Available {
    available(state, collection_type, true).await
}

/// The library's options with every list in its effective order.
pub async fn effective_options(state: &AppState, library: &LibraryRow) -> ProviderOptions {
    let stored = ProviderOptions::from_library(library);
    let metadata = available_metadata(state, &library.collection_type).await;
    let images = available_images(state, &library.collection_type).await;
    ProviderOptions {
        metadata_fetcher_order: effective_order(&stored.metadata_fetcher_order, &metadata.default_order),
        disabled_metadata_fetchers: stored.disabled_metadata_fetchers,
        image_fetcher_order: effective_order(&stored.image_fetcher_order, &images.default_order),
        disabled_image_fetchers: stored.disabled_image_fetchers,
        trickplay: stored.trickplay,
    }
}

/// The metadata providers to ask for an item of `kind` in `library`, in order.
pub async fn metadata_sources(state: &AppState, library: &LibraryRow, kind: ItemKind) -> Vec<Source> {
    let stored = ProviderOptions::from_library(library);
    let available = available_metadata(state, &library.collection_type).await;
    let order = effective_order(&stored.metadata_fetcher_order, &available.default_order);
    select_sources(&order, &stored.disabled_metadata_fetchers, &available.sources, kind)
}

/// The image providers to ask for an item of `kind` in `library`, in order.
pub async fn image_sources(state: &AppState, library: &LibraryRow, kind: ItemKind) -> Vec<Source> {
    let stored = ProviderOptions::from_library(library);
    let available = available_images(state, &library.collection_type).await;
    let order = effective_order(&stored.image_fetcher_order, &available.default_order);
    select_sources(&order, &stored.disabled_image_fetchers, &available.sources, kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ItemKind::*;

    fn names(sources: &[Source]) -> Vec<&str> {
        sources.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn tv_default_puts_plugins_first() {
        let plugins = vec![
            ("TheTVDB".to_string(), vec![Series, Season, Episode, Movie, Person]),
            ("Movies only".to_string(), vec![Movie]),
        ];
        assert_eq!(default_metadata_order("tvshows", &plugins), ["TheTVDB", "TheMovieDb", "TVMaze"]);
        assert_eq!(
            default_image_order("tvshows", &plugins),
            ["TheTVDB", "TheMovieDb", "TVMaze", "Embedded Image Extractor", "Screen Grabber"]
        );
    }

    #[test]
    fn movies_default_puts_tmdb_first() {
        let plugins = vec![
            ("TheTVDB".to_string(), vec![Series, Movie]),
            ("Shows only".to_string(), vec![Series]),
        ];
        assert_eq!(default_metadata_order("movies", &plugins), ["TheMovieDb", "TheTVDB"]);
        assert_eq!(
            default_image_order("movies", &plugins),
            ["TheMovieDb", "TheTVDB", "Embedded Image Extractor", "Screen Grabber"]
        );
        assert_eq!(default_metadata_order("music", &plugins), ["MusicBrainz"]);
    }

    #[test]
    fn new_plugin_is_appended_to_a_stored_order() {
        let defaults = default_metadata_order("tvshows", &[("New plugin".to_string(), vec![Series])]);
        let stored = ["TVMaze".to_string(), "Gone plugin".to_string(), "TheMovieDb".to_string()];
        assert_eq!(effective_order(&stored, &defaults), ["TVMaze", "TheMovieDb", "New plugin"]);
        assert_eq!(effective_order(&[], &defaults), defaults);
    }

    #[test]
    fn disabled_fetchers_are_skipped() {
        let available = vec![
            Source::builtin(Builtin::Tmdb),
            Source::builtin(Builtin::TvMaze),
            Source { id: SourceId::Plugin("p1".into()), name: "TheTVDB".into(), kinds: vec![Series, Episode] },
        ];
        let order = ["TheTVDB".to_string(), "TheMovieDb".to_string(), "TVMaze".to_string()];
        let disabled = ["TheMovieDb".to_string()];
        assert_eq!(names(&select_sources(&order, &disabled, &available, Series)), ["TheTVDB", "TVMaze"]);
        // Built-in providers have nothing for episodes.
        assert_eq!(names(&select_sources(&order, &[], &available, Episode)), ["TheTVDB"]);
        assert_eq!(names(&select_sources(&order, &[], &available, Movie)), ["TheMovieDb"]);
    }
}
