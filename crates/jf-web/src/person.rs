//! A person's page: photo, name, birth and death, biography, links, and the library items they
//! appear in.

use wasm_bindgen_futures::spawn_local;
use yew::prelude::*;

use crate::api;
use crate::app::{render_links, render_shelf_poster_card};
use crate::icons;
use crate::models::{BaseItemDto, SessionAuth};
use crate::router::Route;

#[derive(Properties, PartialEq)]
pub struct PersonPageProps {
    pub auth: SessionAuth,
    pub name: String,
    pub on_navigate: Callback<Route>,
    pub on_play: Callback<(String, Option<i32>, Option<i32>, bool)>,
    pub on_toast: Callback<String>,
}

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];

/// "March 4, 1970" for an ISO date or date-time; the text as given when it is not one.
pub fn format_date(raw: &str) -> String {
    let date = raw.get(..10).unwrap_or(raw);
    let parts: Vec<&str> = date.split('-').collect();
    match parts.as_slice() {
        [y, m, d] => match (m.parse::<usize>(), d.parse::<u32>()) {
            (Ok(m @ 1..=12), Ok(d @ 1..=31)) if y.len() == 4 => format!("{} {d}, {y}", MONTHS[m - 1]),
            _ => raw.to_owned(),
        },
        _ => raw.to_owned(),
    }
}

/// "Born March 4, 1970 in Exampleville" and "Died …" lines, from what is known.
pub fn life_lines(person: &BaseItemDto) -> Vec<String> {
    let mut out = Vec::new();
    let place = person.production_locations.first().map(|p| p.trim()).filter(|p| !p.is_empty());
    match (person.premiere_date.as_deref(), place) {
        (Some(d), Some(p)) => out.push(format!("Born {} in {p}", format_date(d))),
        (Some(d), None) => out.push(format!("Born {}", format_date(d))),
        (None, Some(p)) => out.push(format!("Born in {p}")),
        (None, None) => {}
    }
    if let Some(d) = person.end_date.as_deref() {
        out.push(format!("Died {}", format_date(d)));
    }
    out
}

/// The admin dialog open on a person page.
#[derive(Clone, Copy, PartialEq)]
enum Dialog {
    None,
    Identify,
    Images,
}

#[function_component(PersonPage)]
pub fn person_page(props: &PersonPageProps) -> Html {
    let person = use_state(|| None::<BaseItemDto>);
    let items = use_state(Vec::<BaseItemDto>::new);
    let error = use_state(|| None::<String>);
    let dialog = use_state(|| Dialog::None);
    // Bumped after an admin changed the person, to load them again.
    let reload = use_state(|| 0u32);

    {
        let auth = props.auth.clone();
        let person = person.clone();
        let items = items.clone();
        let error = error.clone();
        use_effect_with((props.name.clone(), *reload), move |(name, _)| {
            let name = name.clone();
            spawn_local(async move {
                match api::fetch_person(&auth, &name).await {
                    Ok(p) => {
                        let id = p.id.clone();
                        let bare = p.overview.is_none() && !p.image_tags.contains_key("Primary");
                        person.set(Some(p));
                        if let Ok(list) = api::fetch_person_items(&auth, &id).await {
                            items.set(list);
                        }
                        // The server asks the providers about a new person in the background:
                        // look once more a little later.
                        if bare {
                            gloo_timers::callback::Timeout::new(4_000, move || {
                                spawn_local(async move {
                                    if let Ok(p) = api::fetch_person(&auth, &name).await {
                                        person.set(Some(p));
                                    }
                                });
                            })
                            .forget();
                        }
                    }
                    Err(e) => error.set(Some(e)),
                }
            });
            || ()
        });
    }

    if let Some(err) = &*error {
        return html! {
            <main class="jf-main">
                <div class="jf-person-missing">
                    <h1 class="jf-person-name">{&props.name}</h1>
                    <p>{"This person could not be found."}</p>
                    <p class="jf-person-error">{err}</p>
                </div>
            </main>
        };
    }
    let Some(p) = &*person else {
        return html! { <main class="jf-main">{icons::page_spinner("Loading")}</main> };
    };

    let photo = p.image_tags.get("Primary").map(|tag| {
        api::image_url_sized(&p.id, "Primary", props.auth.image_token.as_deref(), Some(tag), Some(480), None)
    });
    html! {
        <main class="jf-main">
            <div class="jf-person-head">
                <div class="jf-person-photo">
                    {
                        match photo {
                            Some(src) => html! { <img src={src} alt={p.name.clone()} /> },
                            None => icons::person(96),
                        }
                    }
                </div>
                <div class="jf-person-info">
                    <h1 class="jf-person-name">{&p.name}</h1>
                    { for life_lines(p).into_iter().map(|l| html! { <div class="jf-person-life">{l}</div> }) }
                    {
                        match &p.overview {
                            Some(bio) => html! { <p class="jf-person-bio">{bio}</p> },
                            None => html! {},
                        }
                    }
                    {
                        if p.external_urls.is_empty() {
                            html! {}
                        } else {
                            html! { <div class="jf-meta-table">{render_links(&p.external_urls)}</div> }
                        }
                    }
                    if props.auth.user.policy.is_administrator {
                        <div class="jf-person-actions">
                            <button type="button" class="jf-btn-secondary" onclick={{
                                let dialog = dialog.clone();
                                Callback::from(move |_| dialog.set(Dialog::Identify))
                            }}>{icons::search(16)}{" Identify"}</button>
                            <button type="button" class="jf-btn-secondary" onclick={{
                                let dialog = dialog.clone();
                                Callback::from(move |_| dialog.set(Dialog::Images))
                            }}>{icons::image_icon(16)}{" Edit images"}</button>
                        </div>
                    }
                </div>
            </div>
            {
                match *dialog {
                    Dialog::None => html! {},
                    Dialog::Identify => {
                        let close = dialog.clone();
                        let (done, reload) = (dialog.clone(), reload.clone());
                        html! {
                            <crate::identify::IdentifyDialog
                                auth={props.auth.clone()}
                                item_id={p.id.clone()}
                                item_type="Person"
                                name={p.name.clone()}
                                year={None::<i32>}
                                provider_ids={p.provider_ids.clone()}
                                on_close={Callback::from(move |_| close.set(Dialog::None))}
                                on_applied={Callback::from(move |_| {
                                    done.set(Dialog::None);
                                    reload.set(*reload + 1);
                                })}
                                on_toast={props.on_toast.clone()}
                            />
                        }
                    }
                    Dialog::Images => {
                        let close = dialog.clone();
                        let (done, reload) = (dialog.clone(), reload.clone());
                        html! {
                            <crate::image_picker::RemoteImagePicker
                                auth={props.auth.clone()}
                                item_id={p.id.clone()}
                                image_type="Primary"
                                on_close={Callback::from(move |_| close.set(Dialog::None))}
                                on_downloaded={Callback::from(move |_| {
                                    done.set(Dialog::None);
                                    reload.set(*reload + 1);
                                })}
                                on_toast={props.on_toast.clone()}
                            />
                        }
                    }
                }
            }
            {
                if items.is_empty() {
                    html! {}
                } else {
                    html! {
                        <section class="jf-section">
                            <div class="jf-section-head">
                                <h2 class="jf-section-title">{format!("Appears in ({})", items.len())}</h2>
                            </div>
                            <div class="jf-person-items">
                                {
                                    for items.iter().map(|item| {
                                        render_shelf_poster_card(item, props.auth.image_token.as_deref(), props.on_navigate.clone(), props.on_play.clone())
                                    })
                                }
                            </div>
                        </section>
                    }
                }
            }
        </main>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_life_lines() {
        assert_eq!(format_date("1970-03-04"), "March 4, 1970");
        assert_eq!(format_date("2040-12-31T00:00:00Z"), "December 31, 2040");
        assert_eq!(format_date("sometime"), "sometime");
        let person = BaseItemDto {
            premiere_date: Some("1970-03-04".into()),
            production_locations: vec!["Exampleville, Testland".into()],
            end_date: Some("2040-01-02".into()),
            ..Default::default()
        };
        assert_eq!(life_lines(&person), ["Born March 4, 1970 in Exampleville, Testland", "Died January 2, 2040"]);
        assert!(life_lines(&BaseItemDto::default()).is_empty());
        let place_only = BaseItemDto { production_locations: vec!["Testville".into()], ..Default::default() };
        assert_eq!(life_lines(&place_only), ["Born in Testville"]);
    }
}
