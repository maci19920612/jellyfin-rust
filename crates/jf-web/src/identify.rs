//! The Identify dialog: search every metadata provider for an item and apply the right match.

use std::collections::BTreeMap;

use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;
use web_sys::HtmlInputElement;
use yew::prelude::*;

use crate::api;
use crate::models::{provider_id_rows, MetadataEditorInfo, ProviderIdRow, RemoteSearchResult, SessionAuth};

/// The search request: the name and year typed, the ids filled in, and the item (whose library
/// decides which providers are asked).
pub fn identify_body(name: &str, year: &str, ids: &[ProviderIdRow], item_id: &str) -> Value {
    let ids: BTreeMap<&str, &str> = ids
        .iter()
        .map(|r| (r.key.as_str(), r.value.trim()))
        .filter(|(_, v)| !v.is_empty())
        .collect();
    json!({
        "SearchInfo": { "Name": name.trim(), "Year": year.trim().parse::<i32>().ok(), "ProviderIds": ids },
        "ItemId": item_id,
    })
}

#[derive(Properties, PartialEq)]
pub struct IdentifyProps {
    pub auth: SessionAuth,
    pub item_id: String,
    /// `Series`, `Movie` or `Person`.
    pub item_type: String,
    pub name: String,
    pub year: Option<i32>,
    pub provider_ids: BTreeMap<String, String>,
    pub on_close: Callback<()>,
    pub on_applied: Callback<()>,
    pub on_toast: Callback<String>,
}

#[function_component(IdentifyDialog)]
pub fn identify_dialog(props: &IdentifyProps) -> Html {
    let name = use_state(|| props.name.clone());
    let year = use_state(|| props.year.map(|y| y.to_string()).unwrap_or_default());
    let rows = use_state(Vec::<ProviderIdRow>::new);
    let results = use_state(|| None::<Vec<RemoteSearchResult>>);
    let busy = use_state(|| false);
    let replace_images = use_state(|| true);

    {
        let (auth, id, ids, rows) = (props.auth.clone(), props.item_id.clone(), props.provider_ids.clone(), rows.clone());
        use_effect_with(props.item_id.clone(), move |_| {
            spawn_local(async move {
                let url = format!("/Items/{id}/MetadataEditor");
                if let Ok(info) = api::get_json::<MetadataEditorInfo>(&url, Some(&auth.token)).await {
                    rows.set(provider_id_rows(&info, &ids));
                }
            });
            || ()
        });
    }

    let on_search = {
        let (auth, kind, id) = (props.auth.clone(), props.item_type.clone(), props.item_id.clone());
        let (name, year, rows, results, busy, on_toast) =
            (name.clone(), year.clone(), rows.clone(), results.clone(), busy.clone(), props.on_toast.clone());
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let body = identify_body(&name, &year, &rows, &id);
            let (auth, kind, results, busy, on_toast) = (auth.clone(), kind.clone(), results.clone(), busy.clone(), on_toast.clone());
            busy.set(true);
            spawn_local(async move {
                match api::remote_search(&auth, &kind, &body).await {
                    Ok(found) => results.set(Some(found)),
                    Err(e) => on_toast.emit(format!("Search failed: {e}")),
                }
                busy.set(false);
            });
        })
    };

    let close = {
        let on_close = props.on_close.clone();
        Callback::from(move |_| on_close.emit(()))
    };

    let body = match &*results {
        None => html! {
            <form onsubmit={on_search}>
                <div class="jf-field">
                    <label for="jf-identify-name">{"Name"}</label>
                    <input id="jf-identify-name" class="jf-input" value={(*name).clone()} oninput={{
                        let name = name.clone();
                        Callback::from(move |e: InputEvent| name.set(e.target_unchecked_into::<HtmlInputElement>().value()))
                    }} />
                </div>
                if props.item_type != "Person" {
                    <div class="jf-field">
                        <label for="jf-identify-year">{"Year"}</label>
                        <input id="jf-identify-year" class="jf-input" inputmode="numeric" value={(*year).clone()} oninput={{
                            let year = year.clone();
                            Callback::from(move |e: InputEvent| year.set(e.target_unchecked_into::<HtmlInputElement>().value()))
                        }} />
                    </div>
                }
                {
                    for rows.iter().enumerate().map(|(n, row)| {
                        let rows = rows.clone();
                        let input_id = format!("jf-identify-id-{}", row.key);
                        html! {
                            <div class="jf-field">
                                <label for={input_id.clone()}>{format!("{} ID", row.name)}</label>
                                <input id={input_id} class="jf-input" value={row.value.clone()} oninput={Callback::from(move |e: InputEvent| {
                                    let mut next = (*rows).clone();
                                    if let Some(r) = next.get_mut(n) {
                                        r.value = e.target_unchecked_into::<HtmlInputElement>().value();
                                    }
                                    rows.set(next);
                                })} />
                            </div>
                        }
                    })
                }
                <div class="jf-modal-actions">
                    <button type="button" class="jf-btn-secondary" onclick={close.clone()}>{"Cancel"}</button>
                    <button type="submit" class="jf-btn-primary" disabled={*busy}>{ if *busy { "Searching..." } else { "Search" } }</button>
                </div>
            </form>
        },
        Some(found) => {
            let back = {
                let results = results.clone();
                Callback::from(move |_| results.set(None))
            };
            html! {
                <>
                    if found.is_empty() {
                        <p class="jf-identify-empty">{"No matches found. Check the name, or fill in an ID."}</p>
                    } else {
                        <p class="jf-identify-hint">{"Choose the right match:"}</p>
                        <div class="jf-identify-results">
                            {
                                for found.iter().map(|r| {
                                    let (auth, id, result) = (props.auth.clone(), props.item_id.clone(), r.clone());
                                    let (busy, replace, on_applied, on_toast) =
                                        (busy.clone(), *replace_images, props.on_applied.clone(), props.on_toast.clone());
                                    let poster = r.image_url.as_deref().map(|u| api::remote_image_src(props.auth.image_token.as_deref(), u));
                                    let title = match r.production_year {
                                        Some(y) => format!("{} ({y})", r.name),
                                        None => r.name.clone(),
                                    };
                                    html! {
                                        <button type="button" class="jf-identify-result" disabled={*busy} onclick={Callback::from(move |_| {
                                            let (auth, id, result, busy, on_applied, on_toast) =
                                                (auth.clone(), id.clone(), result.clone(), busy.clone(), on_applied.clone(), on_toast.clone());
                                            busy.set(true);
                                            spawn_local(async move {
                                                match api::apply_remote_result(&auth, &id, &result, replace).await {
                                                    Ok(()) => {
                                                        on_toast.emit(format!("Identified as {}", result.name));
                                                        on_applied.emit(());
                                                    }
                                                    Err(e) => on_toast.emit(format!("Could not apply the match: {e}")),
                                                }
                                                busy.set(false);
                                            });
                                        })}>
                                            <div class="jf-identify-poster">
                                                {
                                                    match poster {
                                                        Some(src) => html! { <img src={src} alt="" loading="lazy" /> },
                                                        None => crate::icons::image_icon(28),
                                                    }
                                                }
                                            </div>
                                            <div class="jf-identify-text">
                                                <div class="jf-identify-title">{title}</div>
                                                <div class="jf-identify-provider">{&r.search_provider_name}</div>
                                                if let Some(ov) = &r.overview {
                                                    <div class="jf-identify-overview">{ov}</div>
                                                }
                                            </div>
                                        </button>
                                    }
                                })
                            }
                        </div>
                        <label class="jf-identify-replace">
                            <input type="checkbox" checked={*replace_images} onchange={{
                                let replace_images = replace_images.clone();
                                Callback::from(move |e: Event| replace_images.set(e.target_unchecked_into::<HtmlInputElement>().checked()))
                            }} />
                            {" Replace existing images"}
                        </label>
                    }
                    <div class="jf-modal-actions">
                        <button type="button" class="jf-btn-secondary" onclick={back}>{"Back"}</button>
                        <button type="button" class="jf-btn-secondary" onclick={close.clone()}>{"Cancel"}</button>
                    </div>
                </>
            }
        }
    };

    html! {
        <div class="jf-modal-backdrop">
            <div class="jf-modal jf-modal-wide" role="dialog" aria-label="Identify">
                <div class="jf-modal-head">
                    <span>{"Identify"}</span>
                    <button type="button" aria-label="Close" onclick={close}>{"✕"}</button>
                </div>
                {body}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProviderIdRow;

    #[test]
    fn identify_body_includes_provider_ids() {
        let rows = vec![
            ProviderIdRow { key: "Tvdb".into(), name: "TheTVDB".into(), value: " 1001 ".into() },
            ProviderIdRow { key: "Imdb".into(), name: "IMDb".into(), value: "".into() },
        ];
        let body = identify_body(" Synthetic Show ", "2001", &rows, "item1");
        assert_eq!(
            body,
            serde_json::json!({
                "SearchInfo": { "Name": "Synthetic Show", "Year": 2001, "ProviderIds": { "Tvdb": "1001" } },
                "ItemId": "item1"
            })
        );
        let no_year = identify_body("Show", "soon", &[], "item1");
        assert_eq!(no_year["SearchInfo"]["Year"], serde_json::Value::Null);
        assert_eq!(no_year["SearchInfo"]["ProviderIds"], serde_json::json!({}));
    }
}
