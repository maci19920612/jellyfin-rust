//! The library editor's "Metadata downloaders" and "Image fetchers": which providers a library
//! asks, in which order; and "Media segments": whether chapter names give segments (Skip Intro),
//! with which patterns. Changes are saved at once.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;
use web_sys::HtmlInputElement;
use yew::prelude::*;

use crate::api;
use crate::icons;
use crate::models::SessionAuth;

/// A library's provider lists, as `/Library/VirtualFolders` returns them (`LibraryOptions`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ProviderLists {
    pub metadata_fetcher_order: Vec<String>,
    pub disabled_metadata_fetchers: Vec<String>,
    pub image_fetcher_order: Vec<String>,
    pub disabled_image_fetchers: Vec<String>,
    /// Segment providers the library does not use, by name.
    pub disabled_media_segment_providers: Vec<String>,
    /// The chapter name patterns in use (the server fills in its defaults).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapter_segment_patterns: Option<ChapterPatterns>,
}

/// The server's name for the provider that finds segments in chapter names.
pub const CHAPTERS_PROVIDER: &str = "Chapter Names";

/// One regular expression per segment type, matched against chapter names.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ChapterPatterns {
    pub intro: String,
    pub outro: String,
    pub recap: String,
    pub preview: String,
    pub commercial: String,
}

impl ChapterPatterns {
    /// The segment types, as labelled in the form, in the order the server tries them.
    pub const TYPES: [&'static str; 5] = ["Recap", "Preview", "Commercial", "Intro", "Outro"];

    pub fn get(&self, segment_type: &str) -> &str {
        match segment_type {
            "Intro" => &self.intro,
            "Outro" => &self.outro,
            "Recap" => &self.recap,
            "Preview" => &self.preview,
            _ => &self.commercial,
        }
    }

    pub fn set(&mut self, segment_type: &str, pattern: String) {
        let field = match segment_type {
            "Intro" => &mut self.intro,
            "Outro" => &mut self.outro,
            "Recap" => &mut self.recap,
            "Preview" => &mut self.preview,
            _ => &mut self.commercial,
        };
        *field = pattern;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Metadata,
    Images,
}

/// `list` with the entry at `index` moved one place up or down (unchanged at the ends).
pub fn moved(list: &[String], index: usize, up: bool) -> Vec<String> {
    let mut out = list.to_vec();
    let other = if up { index.checked_sub(1) } else { Some(index + 1) };
    if let Some(other) = other.filter(|&o| o < out.len() && index < out.len()) {
        out.swap(index, other);
    }
    out
}

impl ProviderLists {
    fn lists_mut(&mut self, kind: Kind) -> (&mut Vec<String>, &mut Vec<String>) {
        match kind {
            Kind::Metadata => (&mut self.metadata_fetcher_order, &mut self.disabled_metadata_fetchers),
            Kind::Images => (&mut self.image_fetcher_order, &mut self.disabled_image_fetchers),
        }
    }

    pub fn order(&self, kind: Kind) -> &[String] {
        match kind {
            Kind::Metadata => &self.metadata_fetcher_order,
            Kind::Images => &self.image_fetcher_order,
        }
    }

    pub fn is_enabled(&self, kind: Kind, name: &str) -> bool {
        let disabled = match kind {
            Kind::Metadata => &self.disabled_metadata_fetchers,
            Kind::Images => &self.disabled_image_fetchers,
        };
        !disabled.iter().any(|d| d == name)
    }

    pub fn set_enabled(&mut self, kind: Kind, name: &str, enabled: bool) {
        let (_, disabled) = self.lists_mut(kind);
        disabled.retain(|d| d != name);
        if !enabled {
            disabled.push(name.to_owned());
        }
    }

    pub fn move_provider(&mut self, kind: Kind, index: usize, up: bool) {
        let (order, _) = self.lists_mut(kind);
        *order = moved(order, index, up);
    }

    pub fn chapters_enabled(&self) -> bool {
        !self.disabled_media_segment_providers.iter().any(|d| d.eq_ignore_ascii_case(CHAPTERS_PROVIDER))
    }

    pub fn set_chapters_enabled(&mut self, enabled: bool) {
        self.disabled_media_segment_providers.retain(|d| !d.eq_ignore_ascii_case(CHAPTERS_PROVIDER));
        if !enabled {
            self.disabled_media_segment_providers.push(CHAPTERS_PROVIDER.to_owned());
        }
    }

    pub fn set_chapter_pattern(&mut self, segment_type: &str, pattern: String) {
        self.chapter_segment_patterns.get_or_insert_with(Default::default).set(segment_type, pattern);
    }
}

/// The body of `POST /Library/VirtualFolders/LibraryOptions`.
pub fn save_payload(library_id: &str, lists: &ProviderLists) -> Value {
    json!({ "Id": library_id, "LibraryOptions": lists })
}

#[derive(Properties, PartialEq)]
pub struct LibraryProvidersProps {
    pub auth: SessionAuth,
    pub library_id: String,
    pub on_toast: Callback<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FolderOptions {
    #[serde(default)]
    item_id: String,
    #[serde(default)]
    library_options: Option<ProviderLists>,
}

#[function_component(LibraryProviders)]
pub fn library_providers(props: &LibraryProvidersProps) -> Html {
    let lists = use_state(|| Option::<ProviderLists>::None);
    {
        let auth = props.auth.clone();
        let library_id = props.library_id.clone();
        let lists = lists.clone();
        let on_toast = props.on_toast.clone();
        use_effect_with(props.library_id.clone(), move |_| {
            spawn_local(async move {
                match api::get_json::<Vec<FolderOptions>>("/Library/VirtualFolders", Some(&auth.token)).await {
                    Ok(folders) => {
                        let found = folders.into_iter().find(|f| f.item_id == library_id);
                        lists.set(Some(found.and_then(|f| f.library_options).unwrap_or_default()));
                    }
                    Err(e) => on_toast.emit(format!("Could not load the providers: {e}")),
                }
            });
            || ()
        });
    }

    let Some(current) = (*lists).clone() else {
        return html! { <div class="jf-field-help">{"Loading providers…"}</div> };
    };

    let change = {
        let auth = props.auth.clone();
        let library_id = props.library_id.clone();
        let lists = lists.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |next: ProviderLists| {
            let previous = (*lists).clone();
            lists.set(Some(next.clone()));
            let auth = auth.clone();
            let body = save_payload(&library_id, &next);
            let lists = lists.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                let url = "/Library/VirtualFolders/LibraryOptions";
                if let Err(e) = api::post_empty(url, Some(&auth.token), Some(&body)).await {
                    on_toast.emit(format!("Saving the providers failed: {e}"));
                    lists.set(previous);
                }
            });
        })
    };

    html! {
        <>
            <h3 class="jf-settings-subtitle">{"Metadata downloaders"}</h3>
            { render_list(&current, Kind::Metadata, &change) }
            <div class="jf-field-help">{"Enable and rank your preferred metadata downloaders in order of priority. Lower priority downloaders are only used to fill in missing information."}</div>
            <h3 class="jf-settings-subtitle">{"Image fetchers"}</h3>
            { render_list(&current, Kind::Images, &change) }
            <div class="jf-field-help">{"Enable and rank your preferred image fetchers in order of priority."}</div>
            <h3 class="jf-settings-subtitle">{"Media segments"}</h3>
            { render_segments(&current, &change) }
        </>
    }
}

/// The chapter name provider: on or off, and its patterns (saved when a field loses focus).
fn render_segments(lists: &ProviderLists, change: &Callback<ProviderLists>) -> Html {
    let enabled = lists.chapters_enabled();
    let toggle = {
        let (lists, change) = (lists.clone(), change.clone());
        Callback::from(move |_| {
            let mut next = lists.clone();
            next.set_chapters_enabled(!enabled);
            change.emit(next);
        })
    };
    let patterns = lists.chapter_segment_patterns.clone().unwrap_or_default();
    html! {
        <>
            <label class="jf-provider-check jf-segments-toggle">
                <input type="checkbox" checked={enabled} onchange={toggle} />
                <span>{"Find intros, credits and other segments in chapter names"}</span>
            </label>
            if enabled {
                {
                    for ChapterPatterns::TYPES.iter().map(|segment_type| {
                        let save = {
                            let (lists, change) = (lists.clone(), change.clone());
                            Callback::from(move |e: Event| {
                                let input: HtmlInputElement = e.target_unchecked_into();
                                let mut next = lists.clone();
                                next.set_chapter_pattern(segment_type, input.value());
                                change.emit(next);
                            })
                        };
                        html! {
                            <div class="jf-field">
                                <label>{format!("{segment_type} chapters")}</label>
                                <input
                                    class="jf-input jf-segment-pattern"
                                    type="text"
                                    spellcheck="false"
                                    aria-label={format!("{segment_type} chapter name pattern")}
                                    value={patterns.get(segment_type).to_owned()}
                                    onchange={save}
                                />
                            </div>
                        }
                    })
                }
            }
            <div class="jf-field-help">{"Segments let players offer Skip Intro and Skip Credits. Each pattern is a regular expression matched against chapter names, ignoring case; an empty one finds nothing. An intro must start in the first half of the file, credits (Outro) in the second. Plugins and the Media Segment Scan task can add segments for files without chapters."}</div>
        </>
    }
}

fn render_list(lists: &ProviderLists, kind: Kind, change: &Callback<ProviderLists>) -> Html {
    let order = lists.order(kind);
    if order.is_empty() {
        return html! { <div class="jf-field-help">{"No providers for this kind of library."}</div> };
    }
    let last = order.len() - 1;
    html! {
        <div class="jf-lib-order-list">
            {
                for order.iter().enumerate().map(|(index, name)| {
                    let enabled = lists.is_enabled(kind, name);
                    let toggle = {
                        let (lists, change, name) = (lists.clone(), change.clone(), name.clone());
                        Callback::from(move |_| {
                            let mut next = lists.clone();
                            next.set_enabled(kind, &name, !enabled);
                            change.emit(next);
                        })
                    };
                    let mover = |up: bool| {
                        let (lists, change) = (lists.clone(), change.clone());
                        Callback::from(move |_| {
                            let mut next = lists.clone();
                            next.move_provider(kind, index, up);
                            change.emit(next);
                        })
                    };
                    html! {
                        <div class="jf-lib-order-row">
                            <label class="jf-provider-check">
                                <input type="checkbox" checked={enabled} onchange={toggle} />
                                <span>{name}</span>
                            </label>
                            <span class="jf-provider-move">
                                <button type="button" class="jf-icon-btn" title="Move up" aria-label={format!("Move {name} up")}
                                    disabled={index == 0} onclick={mover(true)}>{icons::keyboard_arrow_up(20)}</button>
                                <button type="button" class="jf-icon-btn" title="Move down" aria-label={format!("Move {name} down")}
                                    disabled={index == last} onclick={mover(false)}>{icons::keyboard_arrow_down(20)}</button>
                            </span>
                        </div>
                    }
                })
            }
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn opts() -> ProviderLists {
        serde_json::from_value(json!({
            "MetadataFetcherOrder": ["TheTVDB", "TheMovieDb", "TVMaze"],
            "DisabledMetadataFetchers": ["TVMaze"],
            "ImageFetcherOrder": ["TheTVDB", "Screen Grabber"],
            "DisabledImageFetchers": []
        }))
        .unwrap()
    }

    #[test]
    fn moving_a_provider_up_and_down() {
        let list = vec!["A".to_string(), "B".to_string(), "C".to_string()];
        assert_eq!(moved(&list, 1, true), ["B", "A", "C"]);
        assert_eq!(moved(&list, 1, false), ["A", "C", "B"]);
        assert_eq!(moved(&list, 0, true), list, "the first cannot move up");
        assert_eq!(moved(&list, 2, false), list, "the last cannot move down");
    }

    #[test]
    fn toggling_a_provider_updates_the_disabled_list() {
        let mut o = opts();
        o.set_enabled(Kind::Metadata, "TVMaze", true);
        assert!(o.disabled_metadata_fetchers.is_empty());
        o.set_enabled(Kind::Metadata, "TheMovieDb", false);
        o.set_enabled(Kind::Metadata, "TheMovieDb", false);
        assert_eq!(o.disabled_metadata_fetchers, ["TheMovieDb"]);
        o.set_enabled(Kind::Images, "Screen Grabber", false);
        assert_eq!(o.disabled_image_fetchers, ["Screen Grabber"]);
        assert!(!o.is_enabled(Kind::Images, "Screen Grabber"));
        assert!(o.is_enabled(Kind::Images, "TheTVDB"));
    }

    #[test]
    fn chapter_provider_toggle_and_patterns() {
        let mut o: ProviderLists = serde_json::from_value(json!({
            "MetadataFetcherOrder": [],
            "DisabledMediaSegmentProviders": ["chapter names", "Other"],
            "ChapterSegmentPatterns": { "Intro": "intro", "Outro": "credits", "Recap": "", "Preview": "", "Commercial": "" }
        }))
        .unwrap();
        assert!(!o.chapters_enabled(), "names match in any case");
        o.set_chapters_enabled(true);
        assert_eq!(o.disabled_media_segment_providers, ["Other"]);
        o.set_chapters_enabled(false);
        assert!(!o.chapters_enabled());
        o.set_chapter_pattern("Intro", "^op$".into());
        let v = save_payload("lib1", &o);
        assert_eq!(v["LibraryOptions"]["ChapterSegmentPatterns"]["Intro"], "^op$");
        assert_eq!(v["LibraryOptions"]["ChapterSegmentPatterns"]["Outro"], "credits");
        assert_eq!(v["LibraryOptions"]["DisabledMediaSegmentProviders"], json!(["Other", "Chapter Names"]));
    }

    #[test]
    fn options_without_patterns_save_without_them() {
        let v = save_payload("lib1", &opts());
        assert!(v["LibraryOptions"].get("ChapterSegmentPatterns").is_none(), "the server keeps its own");
        assert_eq!(v["LibraryOptions"]["DisabledMediaSegmentProviders"], json!([]));
    }

    #[test]
    fn payload_carries_the_library_id_and_four_lists() {
        let mut o = opts();
        o.move_provider(Kind::Metadata, 2, true);
        let v = save_payload("lib1", &o);
        assert_eq!(v["Id"], "lib1");
        assert_eq!(v["LibraryOptions"]["MetadataFetcherOrder"], json!(["TheTVDB", "TVMaze", "TheMovieDb"]));
        assert_eq!(v["LibraryOptions"]["DisabledMetadataFetchers"], json!(["TVMaze"]));
        assert_eq!(v["LibraryOptions"]["ImageFetcherOrder"], json!(["TheTVDB", "Screen Grabber"]));
        assert_eq!(v["LibraryOptions"]["DisabledImageFetchers"], json!([]));
    }
}
