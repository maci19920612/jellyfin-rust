use serde_json::json;
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlSelectElement};
use yew::prelude::*;

use crate::api;
use crate::models::*;
use crate::player::VideoPlayer;

#[derive(Debug, Clone, PartialEq)]
enum Route {
    Home,
    Library { title: String, query: String },
    ItemDetail(String),
    Search,
    LiveTv,
    SyncPlay,
    Dashboard,
}

#[derive(Debug, Clone, PartialEq)]
struct ActivePlayback {
    item: BaseItemDto,
    audio_idx: Option<i32>,
    subtitle_idx: Option<i32>,
}

fn jellyfin_logo_svg() -> Html {
    html! {
        <svg viewBox="0 0 64 64" fill="none" xmlns="http://www.w3.org/2000/svg">
            <defs>
                <linearGradient id="jfGrad" x1="0" y1="0" x2="64" y2="64" gradientUnits="userSpaceOnUse">
                    <stop offset="0%" stop-color="#aa5cc3"/>
                    <stop offset="100%" stop-color="#00a4dc"/>
                </linearGradient>
            </defs>
            <path d="M32 6C21 6 6 44 11 53C16 62 48 62 53 53C58 44 43 6 32 6ZM32 45C27 45 22 41 25 35C28 29 31 20 32 20C33 20 36 29 39 35C42 41 37 45 32 45Z" fill="url(#jfGrad)"/>
        </svg>
    }
}

#[function_component(App)]
pub fn app() -> Html {
    let public_info = use_state(|| Option::<PublicSystemInfo>::None);
    let session = use_state(api::load_session);
    let route = use_state(|| Route::Home);
    let playback = use_state(|| Option::<ActivePlayback>::None);
    let toast = use_state(|| Option::<String>::None);

    // Load /System/Info/Public on startup
    {
        let public_info = public_info.clone();
        use_effect_with((), move |_| {
            spawn_local(async move {
                if let Ok(info) = api::fetch_public_info().await {
                    public_info.set(Some(info));
                }
            });
            || ()
        });
    }

    let show_toast = {
        let toast = toast.clone();
        Callback::from(move |msg: String| {
            toast.set(Some(msg));
        })
    };

    let Some(info) = (*public_info).clone() else {
        return html! {
            <div class="jf-auth-wrap">
                <div style="color:#a8a8a8;">{"Connecting to Jellyfin Rust..."}</div>
            </div>
        };
    };

    if !info.startup_wizard_completed {
        let on_done = {
            let public_info = public_info.clone();
            let session = session.clone();
            Callback::from(move |auth: SessionAuth| {
                api::save_session(&auth);
                session.set(Some(auth));
                let public_info = public_info.clone();
                spawn_local(async move {
                    if let Ok(i) = api::fetch_public_info().await {
                        public_info.set(Some(i));
                    }
                });
            })
        };
        return html! { <SetupWizard server_name={info.server_name} on_done={on_done} /> };
    }

    let Some(auth) = (*session).clone() else {
        let on_login = {
            let session = session.clone();
            Callback::from(move |auth: SessionAuth| {
                api::save_session(&auth);
                session.set(Some(auth));
            })
        };
        return html! { <LoginView server_name={info.server_name} on_login={on_login} /> };
    };

    let on_navigate = {
        let route = route.clone();
        Callback::from(move |r: Route| route.set(r))
    };

    let on_play = {
        let playback = playback.clone();
        Callback::from(move |p: ActivePlayback| playback.set(Some(p)))
    };

    let on_logout = {
        let session = session.clone();
        let route = route.clone();
        Callback::from(move |_| {
            api::clear_session();
            session.set(None);
            route.set(Route::Home);
        })
    };

    let on_scan = {
        let auth = auth.clone();
        let show_toast = show_toast.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let show_toast = show_toast.clone();
            spawn_local(async move {
                match api::post_empty("/Library/Refresh", Some(&auth.token), None).await {
                    Ok(_) => show_toast.emit("Library scan triggered".to_string()),
                    Err(e) => show_toast.emit(format!("Scan failed: {e}")),
                }
            });
        })
    };

    let server_label = if info.server_name.is_empty() {
        "Jellyfin".to_string()
    } else {
        info.server_name.clone()
    };

    let is_fav_nav = matches!(&*route, Route::Library { title, .. } if title == "Favorites");
    let is_movies_nav = matches!(&*route, Route::Library { title, .. } if title == "Movies");
    let is_shows_nav = matches!(&*route, Route::Library { title, .. } if title == "Shows");
    let is_music_nav = matches!(&*route, Route::Library { title, .. } if title == "Music");

    html! {
        <>
            <header class="jf-header">
                <div class="jf-header-left">
                    <button
                        class="jf-brand"
                        onclick={Callback::from({
                            let on_navigate = on_navigate.clone();
                            move |_| on_navigate.emit(Route::Home)
                        })}
                    >
                        {jellyfin_logo_svg()}
                        <span>{server_label}</span>
                    </button>
                    <nav class="jf-nav">
                        <button
                            class={classes!("jf-nav-link", is_fav_nav.then_some("active"))}
                            onclick={Callback::from({
                                let on_navigate = on_navigate.clone();
                                move |_| on_navigate.emit(Route::Library {
                                    title: "Favorites".to_string(),
                                    query: "Recursive=true&Filters=IsFavorite".to_string(),
                                })
                            })}
                        >{"♥ Favorites"}</button>
                        <button
                            class={classes!("jf-nav-link", is_movies_nav.then_some("active"))}
                            onclick={Callback::from({
                                let on_navigate = on_navigate.clone();
                                move |_| on_navigate.emit(Route::Library {
                                    title: "Movies".to_string(),
                                    query: "Recursive=true&IncludeItemTypes=Movie".to_string(),
                                })
                            })}
                        >{"🎬 Movies"}</button>
                        <button
                            class={classes!("jf-nav-link", is_shows_nav.then_some("active"))}
                            onclick={Callback::from({
                                let on_navigate = on_navigate.clone();
                                move |_| on_navigate.emit(Route::Library {
                                    title: "Shows".to_string(),
                                    query: "Recursive=true&IncludeItemTypes=Series".to_string(),
                                })
                            })}
                        >{"📺 Shows"}</button>
                        <button
                            class={classes!("jf-nav-link", is_music_nav.then_some("active"))}
                            onclick={Callback::from({
                                let on_navigate = on_navigate.clone();
                                move |_| on_navigate.emit(Route::Library {
                                    title: "Music".to_string(),
                                    query: "Recursive=true&IncludeItemTypes=MusicAlbum,Audio".to_string(),
                                })
                            })}
                        >{"♫ Music"}</button>
                    </nav>
                </div>

                <div class="jf-header-right">
                    <button
                        class={classes!("jf-icon-btn", (*route == Route::SyncPlay).then_some("active"))}
                        title="SyncPlay"
                        onclick={Callback::from({
                            let on_navigate = on_navigate.clone();
                            move |_| on_navigate.emit(Route::SyncPlay)
                        })}
                    >{"👥"}</button>
                    <button
                        class={classes!("jf-icon-btn", (*route == Route::LiveTv).then_some("active"))}
                        title="Live TV"
                        onclick={Callback::from({
                            let on_navigate = on_navigate.clone();
                            move |_| on_navigate.emit(Route::LiveTv)
                        })}
                    >{"📡"}</button>
                    <button class="jf-icon-btn" title="Scan Libraries" onclick={on_scan}>{"↻"}</button>
                    {
                        if auth.user.policy.is_administrator {
                            html! {
                                <button
                                    class={classes!("jf-icon-btn", (*route == Route::Dashboard).then_some("active"))}
                                    title="Admin Dashboard"
                                    onclick={Callback::from({
                                        let on_navigate = on_navigate.clone();
                                        move |_| on_navigate.emit(Route::Dashboard)
                                    })}
                                >{"⚙"}</button>
                            }
                        } else {
                            html! {}
                        }
                    }
                    <button
                        class={classes!("jf-icon-btn", (*route == Route::Search).then_some("active"))}
                        title="Search"
                        onclick={Callback::from({
                            let on_navigate = on_navigate.clone();
                            move |_| on_navigate.emit(Route::Search)
                        })}
                    >{"🔍"}</button>
                    <button
                        class="jf-avatar"
                        title={format!("{} (Click to sign out)", auth.user.name)}
                        onclick={on_logout}
                    >
                        {auth.user.name.chars().next().unwrap_or('U').to_string()}
                    </button>
                </div>
            </header>

            {
                if let Some(msg) = (*toast).clone() {
                    html! {
                        <div style="position:fixed;bottom:18px;right:22px;z-index:200;background:#1e293b;border:1px solid #00a4dc;color:#fff;padding:10px 16px;border-radius:6px;display:flex;gap:12px;align-items:center;">
                            <span>{msg}</span>
                            <button onclick={Callback::from({
                                let toast = toast.clone();
                                move |_| toast.set(None)
                            })}>{"✕"}</button>
                        </div>
                    }
                } else {
                    html! {}
                }
            }

            {
                match (*route).clone() {
                    Route::Home => html! {
                        <HomeView auth={auth.clone()} on_navigate={on_navigate.clone()} on_play={on_play.clone()} />
                    },
                    Route::Library { title, query } => {
                        let key = format!("{title}:{query}");
                        html! {
                            <LibraryGridView
                                key={key}
                                auth={auth.clone()}
                                title={title}
                                query={query}
                                on_navigate={on_navigate.clone()}
                                on_play={on_play.clone()}
                            />
                        }
                    }
                    Route::ItemDetail(id) => {
                        let key = id.clone();
                        html! {
                            <ItemDetailView
                                key={key}
                                auth={auth.clone()}
                                item_id={id}
                                on_navigate={on_navigate.clone()}
                                on_play={on_play.clone()}
                            />
                        }
                    }
                    Route::Search => html! {
                        <SearchView auth={auth.clone()} on_navigate={on_navigate.clone()} />
                    },
                    Route::LiveTv => html! {
                        <LiveTvView auth={auth.clone()} />
                    },
                    Route::SyncPlay => html! {
                        <SyncPlayView auth={auth.clone()} />
                    },
                    Route::Dashboard => html! {
                        <DashboardView auth={auth.clone()} on_toast={show_toast} />
                    },
                }
            }

            {
                if let Some(active) = (*playback).clone() {
                    html! {
                        <VideoPlayer
                            auth={auth.clone()}
                            item={active.item}
                            initial_audio_index={active.audio_idx}
                            initial_subtitle_index={active.subtitle_idx}
                            on_close={Callback::from({
                                let playback = playback.clone();
                                move |_| playback.set(None)
                            })}
                        />
                    }
                } else {
                    html! {}
                }
            }
        </>
    }
}

#[derive(Properties, PartialEq)]
struct AuthViewProps {
    server_name: String,
    on_login: Callback<SessionAuth>,
}

#[function_component(LoginView)]
fn login_view(props: &AuthViewProps) -> Html {
    let username = use_state(|| "admin".to_string());
    let password = use_state(String::new);
    let error = use_state(|| Option::<String>::None);

    let on_submit = {
        let username = username.clone();
        let password = password.clone();
        let error = error.clone();
        let on_login = props.on_login.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let u = (*username).clone();
            let p = (*password).clone();
            let error = error.clone();
            let on_login = on_login.clone();
            spawn_local(async move {
                match api::authenticate(&u, &p).await {
                    Ok(auth) => on_login.emit(auth),
                    Err(_) => error.set(Some("Invalid username or password.".to_string())),
                }
            });
        })
    };

    html! {
        <div class="jf-auth-wrap">
            <form class="jf-auth-card" onsubmit={on_submit}>
                <div style="display:flex;align-items:center;gap:10px;margin-bottom:10px;">
                    <div style="width:28px;height:28px;">{jellyfin_logo_svg()}</div>
                    <div class="jf-auth-title">{if props.server_name.is_empty() { "Jellyfin Rust" } else { &props.server_name }}</div>
                </div>
                <div class="jf-auth-sub">{"Sign in to your Jellyfin server."}</div>
                {
                    if let Some(err) = &*error {
                        html! { <div class="jf-error-banner">{err}</div> }
                    } else {
                        html! {}
                    }
                }
                <div class="jf-field">
                    <label>{"Username"}</label>
                    <input
                        class="jf-input"
                        type="text"
                        value={(*username).clone()}
                        oninput={Callback::from(move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            username.set(i.value());
                        })}
                    />
                </div>
                <div class="jf-field">
                    <label>{"Password"}</label>
                    <input
                        class="jf-input"
                        type="password"
                        value={(*password).clone()}
                        oninput={Callback::from(move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            password.set(i.value());
                        })}
                    />
                </div>
                <button class="jf-grad-btn" type="submit">{"Sign In"}</button>
            </form>
        </div>
    }
}

#[derive(Properties, PartialEq)]
struct SetupProps {
    server_name: String,
    on_done: Callback<SessionAuth>,
}

#[function_component(SetupWizard)]
fn setup_wizard(props: &SetupProps) -> Html {
    let username = use_state(|| "admin".to_string());
    let password = use_state(String::new);
    let error = use_state(|| Option::<String>::None);

    let on_submit = {
        let username = username.clone();
        let password = password.clone();
        let error = error.clone();
        let on_done = props.on_done.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let u = (*username).clone();
            let p = (*password).clone();
            let error = error.clone();
            let on_done = on_done.clone();
            spawn_local(async move {
                if let Err(err) = api::complete_startup(&u, &p).await {
                    error.set(Some(format!("Setup failed: {err}")));
                    return;
                }
                match api::authenticate(&u, &p).await {
                    Ok(auth) => on_done.emit(auth),
                    Err(err) => error.set(Some(format!("Login failed: {err}"))),
                }
            });
        })
    };

    html! {
        <div class="jf-auth-wrap">
            <form class="jf-auth-card" onsubmit={on_submit}>
                <div class="jf-auth-title">{"Welcome to "}{&props.server_name}</div>
                <div class="jf-auth-sub">{"Create your administrator account to complete setup."}</div>
                {
                    if let Some(err) = &*error {
                        html! { <div class="jf-error-banner">{err}</div> }
                    } else {
                        html! {}
                    }
                }
                <div class="jf-field">
                    <label>{"Admin Username"}</label>
                    <input
                        class="jf-input"
                        type="text"
                        value={(*username).clone()}
                        oninput={Callback::from(move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            username.set(i.value());
                        })}
                    />
                </div>
                <div class="jf-field">
                    <label>{"Password"}</label>
                    <input
                        class="jf-input"
                        type="password"
                        value={(*password).clone()}
                        oninput={Callback::from(move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            password.set(i.value());
                        })}
                    />
                </div>
                <button class="jf-grad-btn" type="submit">{"Finish Setup"}</button>
            </form>
        </div>
    }
}

#[derive(Properties, PartialEq)]
struct HomeProps {
    auth: SessionAuth,
    on_navigate: Callback<Route>,
    on_play: Callback<ActivePlayback>,
}

#[function_component(HomeView)]
fn home_view(props: &HomeProps) -> Html {
    let views = use_state(Vec::<BaseItemDto>::new);
    let resume = use_state(Vec::<BaseItemDto>::new);
    let next_up = use_state(Vec::<BaseItemDto>::new);
    let latest = use_state(Vec::<BaseItemDto>::new);

    {
        let auth = props.auth.clone();
        let views = views.clone();
        let resume = resume.clone();
        let next_up = next_up.clone();
        let latest = latest.clone();
        use_effect_with(auth.user.id.clone(), move |_| {
            spawn_local(async move {
                if let Ok(v) = api::fetch_views(&auth).await {
                    views.set(v);
                }
                if let Ok(r) = api::fetch_resume(&auth).await {
                    resume.set(r);
                }
                if let Ok(n) = api::fetch_next_up(&auth).await {
                    next_up.set(n);
                }
                if let Ok(l) = api::fetch_latest(&auth).await {
                    latest.set(l);
                }
            });
            || ()
        });
    }

    html! {
        <main class="jf-main">
            <section class="jf-section">
                <div class="jf-section-head">
                    <h2 class="jf-section-title">{"My Media"}</h2>
                </div>
                <div class="jf-row">
                    {
                        for views.iter().map(|v| {
                            let title = v.name.clone();
                            let query = format!("ParentId={}&Recursive=false", v.id);
                            let on_navigate = props.on_navigate.clone();
                            html! {
                                <div
                                    class="jf-media-card"
                                    onclick={Callback::from(move |_| on_navigate.emit(Route::Library {
                                        title: title.clone(),
                                        query: query.clone(),
                                    }))}
                                >
                                    <div class="jf-media-thumb">
                                        <span class="jf-media-overlay">{&v.name}</span>
                                    </div>
                                    <div class="jf-card-caption">{&v.name}</div>
                                </div>
                            }
                        })
                    }
                </div>
            </section>

            {
                if !resume.is_empty() {
                    html! {
                        <section class="jf-section">
                            <div class="jf-section-head">
                                <h2 class="jf-section-title">{"Continue Watching"}</h2>
                            </div>
                            <div class="jf-row">
                                {
                                    for resume.iter().map(|item| render_landscape_card(
                                        item,
                                        &props.auth.token,
                                        props.on_navigate.clone(),
                                        props.on_play.clone(),
                                    ))
                                }
                            </div>
                        </section>
                    }
                } else {
                    html! {}
                }
            }

            {
                if !next_up.is_empty() {
                    html! {
                        <section class="jf-section">
                            <div class="jf-section-head">
                                <h2 class="jf-section-title">{"Next Up ›"}</h2>
                            </div>
                            <div class="jf-row">
                                {
                                    for next_up.iter().map(|item| render_landscape_card(
                                        item,
                                        &props.auth.token,
                                        props.on_navigate.clone(),
                                        props.on_play.clone(),
                                    ))
                                }
                            </div>
                        </section>
                    }
                } else {
                    html! {}
                }
            }

            {
                if !latest.is_empty() {
                    html! {
                        <section class="jf-section">
                            <div class="jf-section-head">
                                <h2 class="jf-section-title">{"Recently Added"}</h2>
                            </div>
                            <div class="jf-row">
                                {
                                    for latest.iter().map(|item| render_landscape_card(
                                        item,
                                        &props.auth.token,
                                        props.on_navigate.clone(),
                                        props.on_play.clone(),
                                    ))
                                }
                            </div>
                        </section>
                    }
                } else {
                    html! {}
                }
            }
        </main>
    }
}

fn render_landscape_card(
    item: &BaseItemDto,
    token: &str,
    on_navigate: Callback<Route>,
    _on_play: Callback<ActivePlayback>,
) -> Html {
    let id = item.id.clone();
    let img = api::image_url(&item.id, "Primary", token);
    let pct = item.progress_pct();
    let played = item.user_data.as_ref().map(|u| u.played).unwrap_or(false);
    let top_line = item
        .series_name
        .clone()
        .unwrap_or_else(|| item.name.clone());
    let sub_line = if item.series_name.is_some() {
        match item.episode_code() {
            Some(c) => format!("{c} - {}", item.name),
            None => item.name.clone(),
        }
    } else {
        item.production_year
            .map(|y| y.to_string())
            .unwrap_or_default()
    };

    html! {
        <div
            class="jf-landscape-card"
            onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
        >
            <div class="jf-thumb-box">
                <img src={img} alt={item.name.clone()} loading="lazy" />
                { if played { html! { <span class="jf-badge">{"✓"}</span> } } else { html! {} } }
                {
                    if pct > 0.5 {
                        html! {
                            <div class="jf-progress-track">
                                <div class="jf-progress-fill" style={format!("width:{pct:.1}%")} />
                            </div>
                        }
                    } else {
                        html! {}
                    }
                }
            </div>
            <div class="jf-card-caption">{top_line}</div>
            <div class="jf-card-sub">{sub_line}</div>
        </div>
    }
}

#[derive(Properties, PartialEq)]
struct LibraryGridProps {
    auth: SessionAuth,
    title: String,
    query: String,
    on_navigate: Callback<Route>,
    on_play: Callback<ActivePlayback>,
}

#[function_component(LibraryGridView)]
fn library_grid_view(props: &LibraryGridProps) -> Html {
    let items = use_state(Vec::<BaseItemDto>::new);
    let total = use_state(|| 0i64);

    {
        let auth = props.auth.clone();
        let query = props.query.clone();
        let items = items.clone();
        let total = total.clone();
        use_effect_with(query.clone(), move |_| {
            spawn_local(async move {
                if let Ok(res) = api::fetch_items(&auth, &query).await {
                    total.set(res.total_record_count);
                    items.set(res.items);
                }
            });
            || ()
        });
    }

    let first_playable = items
        .iter()
        .find(|i| matches!(i.item_type.as_str(), "Movie" | "Episode" | "Audio"))
        .cloned();

    html! {
        <main class="jf-main">
            <div class="jf-grid-toolbar">
                <div class="jf-grid-title-group">
                    <h1 class="jf-grid-title">{&props.title}</h1>
                    <span class="jf-count-pill">{*total}</span>
                </div>
                {
                    if let Some(first) = first_playable {
                        let on_play = props.on_play.clone();
                        html! {
                            <button
                                class="jf-btn-primary"
                                onclick={Callback::from(move |_| on_play.emit(ActivePlayback {
                                    item: first.clone(),
                                    audio_idx: None,
                                    subtitle_idx: None,
                                }))}
                            >{"▶ Play All"}</button>
                        }
                    } else {
                        html! {}
                    }
                }
            </div>

            {
                if items.is_empty() {
                    html! { <div style="color:#a8a8a8;padding:32px 0;">{"No items found in this view."}</div> }
                } else {
                    html! {
                        <div class="jf-poster-grid">
                            {
                                for items.iter().map(|item| {
                                    let id = item.id.clone();
                                    let img = api::image_url(&item.id, "Primary", &props.auth.token);
                                    let on_navigate = props.on_navigate.clone();
                                    let played = item.user_data.as_ref().map(|u| u.played).unwrap_or(false);
                                    html! {
                                        <div
                                            class="jf-poster-card"
                                            onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
                                        >
                                            <div class="jf-poster-box">
                                                <img src={img} alt={item.name.clone()} loading="lazy" />
                                                {
                                                    if played {
                                                        html! { <span class="jf-badge">{"✓"}</span> }
                                                    } else if let Some(c) = item.child_count {
                                                        if c > 0 {
                                                            html! { <span class="jf-badge">{c}</span> }
                                                        } else {
                                                            html! {}
                                                        }
                                                    } else {
                                                        html! {}
                                                    }
                                                }
                                            </div>
                                            <div class="jf-card-caption">{&item.name}</div>
                                            <div class="jf-card-sub">
                                                {item.production_year.map(|y| y.to_string()).unwrap_or_default()}
                                            </div>
                                        </div>
                                    }
                                })
                            }
                        </div>
                    }
                }
            }
        </main>
    }
}

#[derive(Properties, PartialEq)]
struct ItemDetailProps {
    auth: SessionAuth,
    item_id: String,
    on_navigate: Callback<Route>,
    on_play: Callback<ActivePlayback>,
}

#[function_component(ItemDetailView)]
fn item_detail_view(props: &ItemDetailProps) -> Html {
    let item = use_state(|| Option::<BaseItemDto>::None);
    let seasons = use_state(Vec::<BaseItemDto>::new);
    let episodes = use_state(Vec::<BaseItemDto>::new);
    let selected_audio = use_state(|| Option::<i32>::None);
    let selected_sub = use_state(|| Option::<i32>::None);
    let reload_tick = use_state(|| 0u32);

    {
        let auth = props.auth.clone();
        let item_id = props.item_id.clone();
        let item_st = item.clone();
        let seasons_st = seasons.clone();
        let episodes_st = episodes.clone();
        let selected_audio = selected_audio.clone();
        let selected_sub = selected_sub.clone();
        use_effect_with((item_id.clone(), *reload_tick), move |_| {
            spawn_local(async move {
                if let Ok(fetched) = api::fetch_item(&auth, &item_id).await {
                    let first_audio = fetched
                        .media_streams
                        .iter()
                        .find(|s| s.stream_type == "Audio")
                        .map(|s| s.index);
                    selected_audio.set(first_audio);
                    selected_sub.set(None);

                    match fetched.item_type.as_str() {
                        "Series" => {
                            if let Ok(s) = api::fetch_seasons(&auth, &fetched.id).await {
                                seasons_st.set(s);
                            }
                            episodes_st.set(Vec::new());
                        }
                        "Season" => {
                            seasons_st.set(Vec::new());
                            if let Some(sid) = &fetched.series_id
                                && let Ok(eps) =
                                    api::fetch_episodes(&auth, sid, Some(&fetched.id)).await
                            {
                                episodes_st.set(eps);
                            }
                        }
                        _ => {
                            seasons_st.set(Vec::new());
                            episodes_st.set(Vec::new());
                        }
                    }
                    item_st.set(Some(fetched));
                }
            });
            || ()
        });
    }

    let Some(cur) = (*item).clone() else {
        return html! { <main class="jf-main"><div style="color:#a8a8a8;">{"Loading..."}</div></main> };
    };

    let primary_img = api::image_url(&cur.id, "Primary", &props.auth.token);
    let backdrop_img = api::image_url(&cur.id, "Backdrop", &props.auth.token);
    let is_fav = cur.user_data.as_ref().map(|u| u.is_favorite).unwrap_or(false);
    let is_played = cur.user_data.as_ref().map(|u| u.played).unwrap_or(false);

    let video_stream = cur.media_streams.iter().find(|s| s.stream_type == "Video");
    let audio_streams: Vec<&MediaStreamDto> = cur
        .media_streams
        .iter()
        .filter(|s| s.stream_type == "Audio")
        .collect();
    let sub_streams: Vec<&MediaStreamDto> = cur
        .media_streams
        .iter()
        .filter(|s| s.stream_type == "Subtitle")
        .collect();

    let playable_item = match cur.item_type.as_str() {
        "Movie" | "Episode" | "Audio" => Some(cur.clone()),
        "Season" => episodes.first().cloned(),
        _ => None,
    };

    let on_toggle_fav = {
        let auth = props.auth.clone();
        let id = cur.id.clone();
        let reload_tick = reload_tick.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let id = id.clone();
            let reload_tick = reload_tick.clone();
            spawn_local(async move {
                let _ = api::toggle_favorite(&auth, &id, is_fav).await;
                reload_tick.set(*reload_tick + 1);
            });
        })
    };

    let on_toggle_played = {
        let auth = props.auth.clone();
        let id = cur.id.clone();
        let reload_tick = reload_tick.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let id = id.clone();
            let reload_tick = reload_tick.clone();
            spawn_local(async move {
                let _ = api::toggle_played(&auth, &id, is_played).await;
                reload_tick.set(*reload_tick + 1);
            });
        })
    };

    let heading = cur.series_name.clone().unwrap_or_else(|| cur.name.clone());
    let subheading = if cur.series_name.is_some() {
        match cur.episode_code() {
            Some(c) => Some(format!("{c} - {}", cur.name)),
            None => Some(cur.name.clone()),
        }
    } else {
        None
    };

    html! {
        <div class="jf-main-flush">
            <div class="jf-detail-hero">
                <div
                    class="jf-detail-backdrop"
                    style={format!("background-image:url('{backdrop_img}'), url('{primary_img}')")}
                />
                <div class="jf-detail-backdrop-grad" />
            </div>

            <div class="jf-detail-body">
                <div class="jf-detail-poster">
                    <img src={primary_img} alt={cur.name.clone()} />
                </div>

                <div>
                    <div class="jf-detail-ribbon">
                        <div>
                            <div class="jf-detail-title">{heading}</div>
                            {
                                if let Some(sub) = subheading {
                                    html! { <div class="jf-detail-subtitle">{sub}</div> }
                                } else {
                                    html! {}
                                }
                            }
                            <div class="jf-detail-meta">
                                { if let Some(y) = cur.production_year { html! { <span>{y}</span> } } else { html! {} } }
                                { if let Some(rt) = cur.runtime_minutes_label() { html! { <span>{rt}</span> } } else { html! {} } }
                                { if let Some(r) = &cur.official_rating { html! { <span class="jf-rating-tag">{r}</span> } } else { html! {} } }
                                { if let Some(cr) = cur.community_rating { html! { <span>{format!("★ {cr:.1}")}</span> } } else { html! {} } }
                            </div>
                        </div>

                        <div class="jf-detail-actions">
                            {
                                if let Some(target) = playable_item {
                                    let on_play = props.on_play.clone();
                                    let a = *selected_audio;
                                    let s = *selected_sub;
                                    html! {
                                        <button
                                            class="jf-action-circle play"
                                            title="Play"
                                            onclick={Callback::from(move |_| on_play.emit(ActivePlayback {
                                                item: target.clone(),
                                                audio_idx: a,
                                                subtitle_idx: s,
                                            }))}
                                        >{"▶"}</button>
                                    }
                                } else {
                                    html! {}
                                }
                            }
                            <button
                                class={classes!("jf-action-circle", is_played.then_some("played"))}
                                title="Mark Played"
                                onclick={on_toggle_played}
                            >{"✓"}</button>
                            <button
                                class={classes!("jf-action-circle", is_fav.then_some("fav"))}
                                title="Favorite"
                                onclick={on_toggle_fav}
                            >{"♥"}</button>
                        </div>
                    </div>

                    {
                        if video_stream.is_some() || !audio_streams.is_empty() || !sub_streams.is_empty() {
                            html! {
                                <div class="jf-stream-table">
                                    {
                                        if let Some(vs) = video_stream {
                                            let res = match (vs.width, vs.height) {
                                                (Some(w), Some(h)) => format!("{h}p ({w}x{h}) "),
                                                _ => String::new(),
                                            };
                                            let codec = vs.codec.clone().unwrap_or_default().to_uppercase();
                                            html! {
                                                <>
                                                    <div class="jf-stream-label">{"Video"}</div>
                                                    <div class="jf-stream-value">{format!("{res}{codec}")}</div>
                                                </>
                                            }
                                        } else {
                                            html! {}
                                        }
                                    }
                                    {
                                        if !audio_streams.is_empty() {
                                            let cur_audio = *selected_audio;
                                            let selected_audio_cb = selected_audio.clone();
                                            html! {
                                                <>
                                                    <div class="jf-stream-label">{"Audio"}</div>
                                                    <select
                                                        class="jf-select"
                                                        onchange={Callback::from(move |e: Event| {
                                                            let sel: HtmlSelectElement = e.target_unchecked_into();
                                                            selected_audio_cb.set(sel.value().parse::<i32>().ok());
                                                        })}
                                                    >
                                                        {
                                                            for audio_streams.iter().map(|a| html! {
                                                                <option value={a.index.to_string()} selected={cur_audio == Some(a.index)}>
                                                                    {a.label()}
                                                                </option>
                                                            })
                                                        }
                                                    </select>
                                                </>
                                            }
                                        } else {
                                            html! {}
                                        }
                                    }
                                    {
                                        if !sub_streams.is_empty() {
                                            let cur_sub = *selected_sub;
                                            let selected_sub_cb = selected_sub.clone();
                                            html! {
                                                <>
                                                    <div class="jf-stream-label">{"Subtitles"}</div>
                                                    <select
                                                        class="jf-select"
                                                        onchange={Callback::from(move |e: Event| {
                                                            let sel: HtmlSelectElement = e.target_unchecked_into();
                                                            let v = sel.value();
                                                            if v.is_empty() {
                                                                selected_sub_cb.set(None);
                                                            } else {
                                                                selected_sub_cb.set(v.parse::<i32>().ok());
                                                            }
                                                        })}
                                                    >
                                                        <option value="" selected={cur_sub.is_none()}>{"Off"}</option>
                                                        {
                                                            for sub_streams.iter().map(|s| html! {
                                                                <option value={s.index.to_string()} selected={cur_sub == Some(s.index)}>
                                                                    {s.label()}
                                                                </option>
                                                            })
                                                        }
                                                    </select>
                                                </>
                                            }
                                        } else {
                                            html! {}
                                        }
                                    }
                                </div>
                            }
                        } else {
                            html! {}
                        }
                    }

                    {
                        if let Some(ov) = &cur.overview {
                            if !ov.is_empty() {
                                html! { <p class="jf-overview">{ov}</p> }
                            } else {
                                html! {}
                            }
                        } else {
                            html! {}
                        }
                    }

                    {
                        if !cur.genres.is_empty() {
                            html! {
                                <div class="jf-meta-table">
                                    <div class="jf-stream-label">{"Genres"}</div>
                                    <div>{cur.genres.join(", ")}</div>
                                </div>
                            }
                        } else {
                            html! {}
                        }
                    }

                    {
                        if !seasons.is_empty() {
                            html! {
                                <section class="jf-section" style="margin-top:24px;">
                                    <div class="jf-section-head">
                                        <h2 class="jf-section-title">{"Seasons"}</h2>
                                    </div>
                                    <div class="jf-row">
                                        {
                                            for seasons.iter().map(|s| {
                                                let id = s.id.clone();
                                                let img = api::image_url(&s.id, "Primary", &props.auth.token);
                                                let on_navigate = props.on_navigate.clone();
                                                html! {
                                                    <div
                                                        class="jf-poster-card"
                                                        style="flex:0 0 165px;"
                                                        onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
                                                    >
                                                        <div class="jf-poster-box">
                                                            <img src={img} alt={s.name.clone()} loading="lazy" />
                                                        </div>
                                                        <div class="jf-card-caption">{&s.name}</div>
                                                    </div>
                                                }
                                            })
                                        }
                                    </div>
                                </section>
                            }
                        } else {
                            html! {}
                        }
                    }

                    {
                        if !episodes.is_empty() {
                            html! {
                                <section class="jf-section" style="margin-top:20px;">
                                    <div class="jf-episode-list">
                                        {
                                            for episodes.iter().map(|ep| {
                                                let id = ep.id.clone();
                                                let img = api::image_url(&ep.id, "Primary", &props.auth.token);
                                                let on_navigate = props.on_navigate.clone();
                                                let on_play = props.on_play.clone();
                                                let ep_clone = ep.clone();
                                                let label = match ep.index_number {
                                                    Some(n) => format!("{n}. {}", ep.name),
                                                    None => ep.name.clone(),
                                                };
                                                html! {
                                                    <div
                                                        class="jf-episode-row"
                                                        onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
                                                    >
                                                        <div class="jf-episode-thumb">
                                                            <img src={img} alt={ep.name.clone()} loading="lazy" />
                                                        </div>
                                                        <div class="jf-episode-info">
                                                            <div class="jf-episode-name">{label}</div>
                                                            <div class="jf-episode-meta">
                                                                {ep.runtime_minutes_label().unwrap_or_default()}
                                                            </div>
                                                            {
                                                                if let Some(ov) = &ep.overview {
                                                                    html! { <div style="font-size:12.5px;color:#b8b8b8;">{ov}</div> }
                                                                } else {
                                                                    html! {}
                                                                }
                                                            }
                                                        </div>
                                                        <div class="jf-episode-actions">
                                                            <button
                                                                class="jf-action-circle play"
                                                                title="Play Episode"
                                                                onclick={Callback::from(move |e: MouseEvent| {
                                                                    e.stop_propagation();
                                                                    on_play.emit(ActivePlayback {
                                                                        item: ep_clone.clone(),
                                                                        audio_idx: None,
                                                                        subtitle_idx: None,
                                                                    });
                                                                })}
                                                            >{"▶"}</button>
                                                        </div>
                                                    </div>
                                                }
                                            })
                                        }
                                    </div>
                                </section>
                            }
                        } else {
                            html! {}
                        }
                    }
                </div>
            </div>
        </div>
    }
}

#[derive(Properties, PartialEq)]
struct SearchProps {
    auth: SessionAuth,
    on_navigate: Callback<Route>,
}

#[function_component(SearchView)]
fn search_view(props: &SearchProps) -> Html {
    let term = use_state(String::new);
    let results = use_state(Vec::<BaseItemDto>::new);

    let on_input = {
        let term = term.clone();
        let results = results.clone();
        let auth = props.auth.clone();
        Callback::from(move |e: InputEvent| {
            let input: HtmlInputElement = e.target_unchecked_into();
            let val = input.value();
            term.set(val.clone());
            let results = results.clone();
            let auth = auth.clone();
            spawn_local(async move {
                if val.trim().is_empty() {
                    results.set(Vec::new());
                    return;
                }
                if let Ok(res) =
                    api::fetch_items(&auth, &format!("Recursive=true&SearchTerm={val}&Limit=30"))
                        .await
                {
                    results.set(res.items);
                }
            });
        })
    };

    html! {
        <main class="jf-main">
            <div style="max-width:520px;margin-bottom:24px;">
                <input
                    class="jf-input"
                    type="search"
                    placeholder="Search movies, shows, episodes, music..."
                    value={(*term).clone()}
                    oninput={on_input}
                />
            </div>
            <div class="jf-poster-grid">
                {
                    for results.iter().map(|item| {
                        let id = item.id.clone();
                        let img = api::image_url(&item.id, "Primary", &props.auth.token);
                        let on_navigate = props.on_navigate.clone();
                        html! {
                            <div
                                class="jf-poster-card"
                                onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
                            >
                                <div class="jf-poster-box">
                                    <img src={img} alt={item.name.clone()} loading="lazy" />
                                </div>
                                <div class="jf-card-caption">{&item.name}</div>
                                <div class="jf-card-sub">{&item.item_type}</div>
                            </div>
                        }
                    })
                }
            </div>
        </main>
    }
}

#[derive(Properties, PartialEq)]
struct AuthOnlyProps {
    auth: SessionAuth,
}

#[function_component(LiveTvView)]
fn live_tv_view(props: &AuthOnlyProps) -> Html {
    let channels = use_state(Vec::<LiveTvChannelDto>::new);
    let m3u_url = use_state(String::new);
    let reload = use_state(|| 0u32);

    {
        let auth = props.auth.clone();
        let channels = channels.clone();
        use_effect_with(*reload, move |_| {
            spawn_local(async move {
                if let Ok(res) = api::get_json::<QueryResult<LiveTvChannelDto>>(
                    "/LiveTv/Channels",
                    Some(&auth.token),
                )
                .await
                {
                    channels.set(res.items);
                }
            });
            || ()
        });
    }

    let on_add_m3u = {
        let auth = props.auth.clone();
        let m3u_url = m3u_url.clone();
        let reload = reload.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let auth = auth.clone();
            let url = (*m3u_url).clone();
            let m3u_url = m3u_url.clone();
            let reload = reload.clone();
            spawn_local(async move {
                if !url.trim().is_empty()
                    && api::post_empty(
                        "/LiveTv/TunerHosts",
                        Some(&auth.token),
                        Some(&json!({ "Type": "m3u", "Url": url, "FriendlyName": "M3U Tuner" })),
                    )
                    .await
                    .is_ok()
                {
                    m3u_url.set(String::new());
                    reload.set(*reload + 1);
                }
            });
        })
    };

    html! {
        <main class="jf-main">
            <h1 class="jf-grid-title" style="margin-bottom:18px;">{"Live TV"}</h1>
            <div class="jf-panel">
                <h3>{"Add M3U Tuner"}</h3>
                <form class="jf-inline-form" onsubmit={on_add_m3u}>
                    <input
                        class="jf-input"
                        style="max-width:420px;"
                        placeholder="Path or URL to .m3u playlist"
                        value={(*m3u_url).clone()}
                        oninput={Callback::from(move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            m3u_url.set(i.value());
                        })}
                    />
                    <button class="jf-btn-primary" type="submit">{"Add Tuner"}</button>
                </form>
            </div>
            <div class="jf-panel">
                <h3>{"Channels"}</h3>
                {
                    if channels.is_empty() {
                        html! { <div style="color:#a8a8a8;">{"No Live TV channels configured yet."}</div> }
                    } else {
                        html! {
                            <table class="jf-table">
                                <thead><tr><th>{"#"}</th><th>{"Channel"}</th></tr></thead>
                                <tbody>
                                    {
                                        for channels.iter().map(|c| html! {
                                            <tr>
                                                <td>{c.number.clone().unwrap_or_default()}</td>
                                                <td>{&c.name}</td>
                                            </tr>
                                        })
                                    }
                                </tbody>
                            </table>
                        }
                    }
                }
            </div>
        </main>
    }
}

#[function_component(SyncPlayView)]
fn syncplay_view(props: &AuthOnlyProps) -> Html {
    let groups = use_state(Vec::<SyncPlayGroupDto>::new);
    let name = use_state(|| "Watch Party".to_string());
    let reload = use_state(|| 0u32);

    {
        let auth = props.auth.clone();
        let groups = groups.clone();
        use_effect_with(*reload, move |_| {
            spawn_local(async move {
                if let Ok(list) =
                    api::get_json::<Vec<SyncPlayGroupDto>>("/SyncPlay/List", Some(&auth.token))
                        .await
                {
                    groups.set(list);
                }
            });
            || ()
        });
    }

    let on_create = {
        let auth = props.auth.clone();
        let name = name.clone();
        let reload = reload.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let auth = auth.clone();
            let gname = (*name).clone();
            let reload = reload.clone();
            spawn_local(async move {
                let _ = api::post_empty(
                    "/SyncPlay/New",
                    Some(&auth.token),
                    Some(&json!({ "GroupName": gname })),
                )
                .await;
                reload.set(*reload + 1);
            });
        })
    };

    html! {
        <main class="jf-main">
            <h1 class="jf-grid-title" style="margin-bottom:18px;">{"SyncPlay"}</h1>
            <div class="jf-panel">
                <h3>{"Create Watch Group"}</h3>
                <form class="jf-inline-form" onsubmit={on_create}>
                    <input
                        class="jf-input"
                        style="max-width:300px;"
                        value={(*name).clone()}
                        oninput={Callback::from(move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            name.set(i.value());
                        })}
                    />
                    <button class="jf-btn-primary" type="submit">{"Create Group"}</button>
                </form>
            </div>
            <div class="jf-panel">
                <h3>{"Active Groups"}</h3>
                {
                    if groups.is_empty() {
                        html! { <div style="color:#a8a8a8;">{"No active SyncPlay groups."}</div> }
                    } else {
                        html! {
                            <table class="jf-table">
                                <thead><tr><th>{"Group"}</th><th>{"State"}</th><th>{"Participants"}</th></tr></thead>
                                <tbody>
                                    {
                                        for groups.iter().map(|g| html! {
                                            <tr>
                                                <td>{&g.group_name}</td>
                                                <td>{&g.state}</td>
                                                <td>{g.participants.len()}</td>
                                            </tr>
                                        })
                                    }
                                </tbody>
                            </table>
                        }
                    }
                }
            </div>
        </main>
    }
}

#[derive(Properties, PartialEq)]
struct DashboardProps {
    auth: SessionAuth,
    on_toast: Callback<String>,
}

#[function_component(DashboardView)]
fn dashboard_view(props: &DashboardProps) -> Html {
    let folders = use_state(Vec::<VirtualFolderDto>::new);
    let users = use_state(Vec::<UserDto>::new);
    let tasks = use_state(Vec::<ScheduledTaskDto>::new);
    let lib_name = use_state(String::new);
    let lib_path = use_state(String::new);
    let lib_type = use_state(|| "mixed".to_string());
    let reload = use_state(|| 0u32);

    {
        let auth = props.auth.clone();
        let folders = folders.clone();
        let users = users.clone();
        let tasks = tasks.clone();
        use_effect_with(*reload, move |_| {
            spawn_local(async move {
                if let Ok(f) = api::get_json::<Vec<VirtualFolderDto>>(
                    "/Library/VirtualFolders",
                    Some(&auth.token),
                )
                .await
                {
                    folders.set(f);
                }
                if let Ok(u) = api::get_json::<Vec<UserDto>>("/Users", Some(&auth.token)).await {
                    users.set(u);
                }
                if let Ok(t) =
                    api::get_json::<Vec<ScheduledTaskDto>>("/ScheduledTasks", Some(&auth.token))
                        .await
                {
                    tasks.set(t);
                }
            });
            || ()
        });
    }

    let on_add_lib = {
        let auth = props.auth.clone();
        let lib_name = lib_name.clone();
        let lib_path = lib_path.clone();
        let lib_type = lib_type.clone();
        let reload = reload.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let auth = auth.clone();
            let name = (*lib_name).clone();
            let path = (*lib_path).clone();
            let ctype = (*lib_type).clone();
            let lib_name = lib_name.clone();
            let lib_path = lib_path.clone();
            let reload = reload.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                let url = format!(
                    "/Library/VirtualFolders?name={name}&collectionType={ctype}&refreshLibrary=true"
                );
                let body = json!({
                    "LibraryOptions": { "PathInfos": [{ "Path": path }] }
                });
                match api::post_empty(&url, Some(&auth.token), Some(&body)).await {
                    Ok(_) => {
                        lib_name.set(String::new());
                        lib_path.set(String::new());
                        reload.set(*reload + 1);
                        on_toast.emit("Library added and scan started".to_string());
                    }
                    Err(e) => on_toast.emit(format!("Failed to add library: {e}")),
                }
            });
        })
    };

    html! {
        <main class="jf-main">
            <h1 class="jf-grid-title" style="margin-bottom:18px;">{"Server Dashboard"}</h1>

            <div class="jf-panel">
                <h3>{"Media Libraries"}</h3>
                <form class="jf-inline-form" style="margin-bottom:14px;" onsubmit={on_add_lib}>
                    <input
                        class="jf-input"
                        style="max-width:180px;"
                        placeholder="Library Name"
                        value={(*lib_name).clone()}
                        oninput={Callback::from(move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            lib_name.set(i.value());
                        })}
                    />
                    <input
                        class="jf-input"
                        style="max-width:320px;"
                        placeholder="/path/to/media"
                        value={(*lib_path).clone()}
                        oninput={Callback::from(move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            lib_path.set(i.value());
                        })}
                    />
                    <select
                        class="jf-select"
                        style="max-width:150px;"
                        onchange={Callback::from(move |e: Event| {
                            let s: HtmlSelectElement = e.target_unchecked_into();
                            lib_type.set(s.value());
                        })}
                    >
                        <option value="mixed">{"Mixed"}</option>
                        <option value="movies">{"Movies"}</option>
                        <option value="tvshows">{"Shows"}</option>
                        <option value="music">{"Music"}</option>
                    </select>
                    <button class="jf-btn-primary" type="submit">{"Add Library"}</button>
                </form>

                <table class="jf-table">
                    <thead><tr><th>{"Name"}</th><th>{"Type"}</th><th>{"Paths"}</th></tr></thead>
                    <tbody>
                        {
                            for folders.iter().map(|f| html! {
                                <tr>
                                    <td>{&f.name}</td>
                                    <td>{f.collection_type.clone().unwrap_or_else(|| "mixed".to_string())}</td>
                                    <td>{f.locations.join(", ")}</td>
                                </tr>
                            })
                        }
                    </tbody>
                </table>
            </div>

            <div class="jf-panel">
                <h3>{"Scheduled Tasks"}</h3>
                <table class="jf-table">
                    <thead><tr><th>{"Task"}</th><th>{"State"}</th><th>{"Action"}</th></tr></thead>
                    <tbody>
                        {
                            for tasks.iter().map(|t| {
                                let id = t.id.clone();
                                let auth = props.auth.clone();
                                let on_toast = props.on_toast.clone();
                                html! {
                                    <tr>
                                        <td>{&t.name}</td>
                                        <td>{&t.state}</td>
                                        <td>
                                            <button
                                                class="jf-btn-secondary"
                                                onclick={Callback::from(move |_| {
                                                    let auth = auth.clone();
                                                    let id = id.clone();
                                                    let on_toast = on_toast.clone();
                                                    spawn_local(async move {
                                                        let _ = api::post_empty(
                                                            &format!("/ScheduledTasks/Running/{id}"),
                                                            Some(&auth.token),
                                                            None,
                                                        ).await;
                                                        on_toast.emit(format!("Started task {id}"));
                                                    });
                                                })}
                                            >{"Run"}</button>
                                        </td>
                                    </tr>
                                }
                            })
                        }
                    </tbody>
                </table>
            </div>

            <div class="jf-panel">
                <h3>{"Users"}</h3>
                <table class="jf-table">
                    <thead><tr><th>{"Username"}</th><th>{"Role"}</th><th>{"Status"}</th></tr></thead>
                    <tbody>
                        {
                            for users.iter().map(|u| html! {
                                <tr>
                                    <td>{&u.name}</td>
                                    <td>{if u.policy.is_administrator { "Admin" } else { "User" }}</td>
                                    <td>{if u.policy.is_disabled { "Disabled" } else { "Active" }}</td>
                                </tr>
                            })
                        }
                    </tbody>
                </table>
            </div>
        </main>
    }
}
