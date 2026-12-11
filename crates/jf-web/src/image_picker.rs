//! The remote image picker: the images an item's providers offer, by type, provider and
//! language; choosing one makes it the item's image.

use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlSelectElement};
use yew::prelude::*;

use crate::api;
use crate::models::{ImageProviderInfo, RemoteImageInfo, SessionAuth};

#[derive(Properties, PartialEq)]
pub struct ImagePickerProps {
    pub auth: SessionAuth,
    /// An item or a person.
    pub item_id: String,
    /// The image type to show first.
    pub image_type: String,
    pub on_close: Callback<()>,
    pub on_downloaded: Callback<()>,
    pub on_toast: Callback<String>,
}

/// "Primary" first, then the other types the providers offer, each once.
pub fn picker_types(providers: &[ImageProviderInfo], current: &str) -> Vec<String> {
    let mut types = vec!["Primary".to_owned()];
    for t in providers.iter().flat_map(|p| p.supported_images.iter()).chain(std::iter::once(&current.to_owned())) {
        if !types.contains(t) {
            types.push(t.clone());
        }
    }
    types
}

/// "TheTVDB · 680×1000 · en"
pub fn image_caption(image: &RemoteImageInfo) -> String {
    let mut parts = vec![image.provider_name.clone()];
    if let (Some(w), Some(h)) = (image.width, image.height) {
        parts.push(format!("{w}×{h}"));
    }
    if let Some(lang) = image.language.as_deref().filter(|l| !l.is_empty()) {
        parts.push(lang.to_owned());
    }
    parts.join(" · ")
}

#[function_component(RemoteImagePicker)]
pub fn remote_image_picker(props: &ImagePickerProps) -> Html {
    let image_type = use_state(|| props.image_type.clone());
    let provider = use_state(String::new);
    let all_languages = use_state(|| false);
    let providers = use_state(Vec::<ImageProviderInfo>::new);
    let images = use_state(|| None::<Vec<RemoteImageInfo>>);
    let saving = use_state(|| false);

    {
        let (auth, id, providers) = (props.auth.clone(), props.item_id.clone(), providers.clone());
        use_effect_with(props.item_id.clone(), move |_| {
            spawn_local(async move {
                if let Ok(list) = api::fetch_remote_image_providers(&auth, &id).await {
                    providers.set(list);
                }
            });
            || ()
        });
    }
    {
        let (auth, id, images, on_toast) = (props.auth.clone(), props.item_id.clone(), images.clone(), props.on_toast.clone());
        let deps = ((*image_type).clone(), (*provider).clone(), *all_languages);
        use_effect_with(deps, move |(image_type, provider, all)| {
            images.set(None);
            let (image_type, provider, all) = (image_type.clone(), provider.clone(), *all);
            spawn_local(async move {
                match api::fetch_remote_images(&auth, &id, &image_type, &provider, all).await {
                    Ok(found) => images.set(Some(found.images)),
                    Err(e) => {
                        images.set(Some(Vec::new()));
                        on_toast.emit(format!("Could not load images: {e}"));
                    }
                }
            });
            || ()
        });
    }

    let close = {
        let on_close = props.on_close.clone();
        Callback::from(move |_| on_close.emit(()))
    };
    let types = picker_types(&providers, &image_type);

    html! {
        <div class="jf-modal-backdrop">
            <div class="jf-modal jf-modal-wide" role="dialog" aria-label="Choose an image">
                <div class="jf-modal-head">
                    <span>{"Choose an image"}</span>
                    <button type="button" aria-label="Close" onclick={close.clone()}>{"✕"}</button>
                </div>
                <div class="jf-picker-controls">
                    <div class="jf-field">
                        <label for="jf-picker-type">{"Type"}</label>
                        <select id="jf-picker-type" class="jf-select" onchange={{
                            let image_type = image_type.clone();
                            Callback::from(move |e: Event| image_type.set(e.target_unchecked_into::<HtmlSelectElement>().value()))
                        }}>
                            { for types.iter().map(|t| html! { <option value={t.clone()} selected={*t == *image_type}>{t}</option> }) }
                        </select>
                    </div>
                    <div class="jf-field">
                        <label for="jf-picker-provider">{"Provider"}</label>
                        <select id="jf-picker-provider" class="jf-select" onchange={{
                            let provider = provider.clone();
                            Callback::from(move |e: Event| provider.set(e.target_unchecked_into::<HtmlSelectElement>().value()))
                        }}>
                            <option value="" selected={provider.is_empty()}>{"All"}</option>
                            { for providers.iter().map(|p| html! { <option value={p.name.clone()} selected={p.name == *provider}>{&p.name}</option> }) }
                        </select>
                    </div>
                    <label class="jf-picker-languages">
                        <input type="checkbox" checked={*all_languages} onchange={{
                            let all_languages = all_languages.clone();
                            Callback::from(move |e: Event| all_languages.set(e.target_unchecked_into::<HtmlInputElement>().checked()))
                        }} />
                        {" All languages"}
                    </label>
                </div>
                {
                    match &*images {
                        None => crate::icons::page_spinner("Loading images"),
                        Some(list) if list.is_empty() => html! { <p class="jf-identify-empty">{"No images found."}</p> },
                        Some(list) => html! {
                            <div class="jf-picker-grid">
                                {
                                    for list.iter().map(|image| {
                                        let (auth, id, kind, url) = (props.auth.clone(), props.item_id.clone(), (*image_type).clone(), image.url.clone());
                                        let (saving, on_downloaded, on_toast) = (saving.clone(), props.on_downloaded.clone(), props.on_toast.clone());
                                        let caption = image_caption(image);
                                        html! {
                                            <button type="button" class="jf-picker-image" title={format!("Use this image ({caption})")} disabled={*saving}
                                                onclick={Callback::from(move |_| {
                                                    let (auth, id, kind, url, saving, on_downloaded, on_toast) =
                                                        (auth.clone(), id.clone(), kind.clone(), url.clone(), saving.clone(), on_downloaded.clone(), on_toast.clone());
                                                    saving.set(true);
                                                    spawn_local(async move {
                                                        match api::download_remote_image(&auth, &id, &kind, &url).await {
                                                            Ok(()) => {
                                                                on_toast.emit("Image saved".to_string());
                                                                on_downloaded.emit(());
                                                            }
                                                            Err(e) => on_toast.emit(format!("Could not save the image: {e}")),
                                                        }
                                                        saving.set(false);
                                                    });
                                                })}>
                                                <img src={api::remote_image_src(props.auth.image_token.as_deref(), &image.url)} alt="" loading="lazy" />
                                                <span class="jf-picker-meta">{caption}</span>
                                            </button>
                                        }
                                    })
                                }
                            </div>
                        },
                    }
                }
                <div class="jf-modal-actions">
                    <button type="button" class="jf-btn-secondary" onclick={close}>{"Close"}</button>
                </div>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_and_captions() {
        let providers = vec![
            ImageProviderInfo { name: "TheMovieDb".into(), supported_images: vec!["Primary".into(), "Backdrop".into()] },
            ImageProviderInfo { name: "TheTVDB".into(), supported_images: vec!["Backdrop".into(), "Logo".into()] },
        ];
        assert_eq!(picker_types(&providers, "Banner"), ["Primary", "Backdrop", "Logo", "Banner"]);
        let image = RemoteImageInfo {
            provider_name: "TheTVDB".into(),
            url: "x".into(),
            width: Some(680),
            height: Some(1000),
            language: Some("en".into()),
            ..Default::default()
        };
        assert_eq!(image_caption(&image), "TheTVDB · 680×1000 · en");
        assert_eq!(image_caption(&RemoteImageInfo { provider_name: "A".into(), ..Default::default() }), "A");
    }
}
