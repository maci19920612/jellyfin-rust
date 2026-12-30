use gloo_events::EventListener;
use gloo_timers::callback::Interval;
use serde_json::json;
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlSelectElement, HtmlTextAreaElement};
use yew::prelude::*;

use crate::api;
use crate::dashboard::AdminDashboardView;
use crate::icons;
use crate::models::*;
use crate::playback_transfer::{receive_handoff, ElsewhereOffers};
use crate::player::VideoPlayer;
use crate::router::{self, Route};
use crate::settings::{self, QuickConnectView, SettingsView};
use crate::taken_over::{TakenOver, TakenOverDialog};

fn format_item_ends_at(runtime_ticks: Option<i64>) -> Option<String> {
    let rt = runtime_ticks?;
    if rt <= 0 {
        return None;
    }
    let rem_ms = (rt as f64 / 10_000.0).max(0.0);
    let end_ms = js_sys::Date::now() + rem_ms;
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(end_ms));
    let h24 = d.get_hours();
    let m = d.get_minutes();
    let suffix = if h24 >= 12 { "PM" } else { "AM" };
    let h12 = match h24 % 12 {
        0 => 12,
        n => n,
    };
    Some(format!("Ends at {h12}:{m:02} {suffix}"))
}

/// How often the app checks whether the image token is due for renewal.
const IMAGE_TOKEN_CHECK_INTERVAL_MS: u32 = 5 * 60 * 1000;

/// Fetches a new image token when the saved session has none or one older than 12 hours. The
/// updated session re-renders every image URL with it. On failure, images stay without a token
/// until the next check retries.
fn refresh_image_token_if_stale(session: UseStateHandle<Option<SessionAuth>>) {
    let Some(auth) = api::load_session() else {
        return;
    };
    if !api::image_token_needs_refresh(&auth, js_sys::Date::now()) {
        return;
    }
    spawn_local(async move {
        if let Ok(Some(updated)) = api::refresh_image_token(&auth).await {
            session.set(Some(updated));
        }
    });
}

#[function_component(App)]
pub fn app() -> Html {
    let public_info = use_state(|| Option::<PublicSystemInfo>::None);
    let session = use_state(api::load_session);
    let route = use_state(router::current_route);
    let toast = use_state(|| Option::<String>::None);
    // A playback of this tab that another device took over, until the user has seen it.
    let taken_over = use_state(|| Option::<TakenOver>::None);
    let user_menu_open = use_state(|| false);
    let user_views = use_state(Vec::<BaseItemDto>::new);
    let views_reload_tick = use_state(|| 0u32);

    // Sync browser Back / Forward / hashchange & 401 session-expired events into Yew state
    {
        let route = route.clone();
        let user_menu_open = user_menu_open.clone();
        let session = session.clone();
        let toast = toast.clone();
        use_effect_with((), move |_| {
            let win = gloo_utils::window();
            if win.location().hash().unwrap_or_default().is_empty() {
                router::push_route(&Route::Home);
            }
            let route_hash = route.clone();
            let user_menu_hash = user_menu_open.clone();
            let hash_listener = EventListener::new(&win, "hashchange", move |_| {
                user_menu_hash.set(false);
                route_hash.set(router::current_route());
            });
            let pop_listener = EventListener::new(&win, "popstate", move |_| {
                user_menu_open.set(false);
                route.set(router::current_route());
            });
            let auth_listener = EventListener::new(&win, api::AUTH_EXPIRED_EVENT, move |_| {
                api::clear_session();
                session.set(None);
                toast.set(Some("Session expired — please sign in again".to_string()));
            });
            move || {
                drop(hash_listener);
                drop(pop_listener);
                drop(auth_listener);
            }
        });
    }

    // A new playback or a sign-out makes the word of the last one's takeover old.
    {
        let taken_over = taken_over.clone();
        let plays = matches!(*route, Route::Video { .. });
        use_effect_with((plays, session.is_some()), move |(plays, signed_in)| {
            if *plays || !signed_in {
                taken_over.set(None);
            }
        });
    }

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
        Callback::from(move |msg: String| toast.set(Some(msg)))
    };

    // Validate cached session and load user's saved preferences and library views when signed in
    {
        let auth_opt = (*session).clone();
        let user_views = user_views.clone();
        let tick = *views_reload_tick;
        use_effect_with(
            (auth_opt.as_ref().map(|a| a.user.id.clone()), tick),
            move |_| {
                if let Some(a) = auth_opt {
                    spawn_local(async move {
                        if api::validate_session(&a).await.is_err() {
                            return;
                        }
                        let auth = a.clone();
                        spawn_local(async move {
                            // It is known by its old name until the next time if this fails.
                            let _ = api::name_session(&auth).await;
                        });
                        let prefs = settings::fetch_user_prefs(&a).await;
                        if let Ok(mut fetched) = api::fetch_views(&a).await {
                            if !prefs.library_order.is_empty() {
                                fetched.sort_by_key(|v| {
                                    prefs
                                        .library_order
                                        .iter()
                                        .position(|id| id == &v.id)
                                        .unwrap_or(usize::MAX)
                                });
                            } else {
                                fetched.sort_by_key(|a| a.name.to_lowercase());
                            }
                            user_views.set(fetched);
                        }
                    });
                } else {
                    user_views.set(Vec::new());
                }
                || ()
            },
        );
    }

    // Image token: fetched after sign-in and at startup when missing or older than 12 hours,
    // and re-checked every few minutes while the app stays open (it lasts 24 hours).
    {
        let session = session.clone();
        let session_token = (*session).as_ref().map(|a| a.token.clone());
        use_effect_with(session_token, move |session_token| {
            let interval = session_token.as_ref().map(|_| {
                refresh_image_token_if_stale(session.clone());
                Interval::new(IMAGE_TOKEN_CHECK_INTERVAL_MS, move || {
                    refresh_image_token_if_stale(session.clone())
                })
            });
            move || drop(interval)
        });
    }

    let Some(info) = (*public_info).clone() else {
        return html! {
            <div class="jf-auth-wrap">
                {icons::page_spinner("Connecting to Jellyfin")}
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
        return html! { <SetupWizard server_name={info.server_name} token_required={info.setup_token_required} on_done={on_done} /> };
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
        let user_menu_open = user_menu_open.clone();
        Callback::from(move |r: Route| {
            user_menu_open.set(false);
            router::push_route(&r);
            route.set(r);
        })
    };

    let on_play = {
        let on_navigate = on_navigate.clone();
        Callback::from(
            move |(item_id, audio_idx, subtitle_idx, restart): (
                String,
                Option<i32>,
                Option<i32>,
                bool,
            )| {
                on_navigate.emit(Route::Video {
                    item_id,
                    audio_idx,
                    subtitle_idx,
                    restart,
                });
            },
        )
    };

    let on_logout = {
        let session = session.clone();
        let route = route.clone();
        let user_menu_open = user_menu_open.clone();
        Callback::from(move |_| {
            api::clear_session();
            user_menu_open.set(false);
            session.set(None);
            router::push_route(&Route::Home);
            route.set(Route::Home);
        })
    };

    // Official jellyfin-web hides the AppToolbar while on /video
    if let Route::Video {
        item_id,
        audio_idx,
        subtitle_idx,
        restart,
    } = (*route).clone()
    {
        let on_switch_item = {
            let route = route.clone();
            Callback::from(move |next_id: String| {
                let next_route = Route::Video {
                    item_id: next_id,
                    audio_idx: None,
                    subtitle_idx: None,
                    restart: true,
                };
                router::replace_route(&next_route);
                route.set(next_route);
            })
        };
        let key = format!("{item_id}:{restart}");
        return html! {
            <VideoRouteView
                key={key}
                auth={auth}
                item_id={item_id}
                audio_idx={audio_idx}
                subtitle_idx={subtitle_idx}
                restart={restart}
                on_taken_over={Callback::from(move |by| taken_over.set(Some(by)))}
                on_switch_item={on_switch_item}
            />
        };
    }

    let server_label = if info.server_name.is_empty() {
        "Jellyfin".to_string()
    } else {
        info.server_name.clone()
    };

    let show_back = !matches!(*route, Route::Home);

    html! {
        <>
            <header class="jf-header">
                <div class="jf-header-left">
                    {
                        if show_back {
                            html! {
                                <button
                                    class="jf-icon-btn"
                                    title="Back"
                                    aria-label="Back"
                                    onclick={Callback::from(|_| router::navigate_back())}
                                >{icons::arrow_back(20)}</button>
                            }
                        } else {
                            html! {}
                        }
                    }
                    <button
                        class="jf-brand"
                        onclick={Callback::from({
                            let on_navigate = on_navigate.clone();
                            move |_| on_navigate.emit(Route::Home)
                        })}
                    >
                        {icons::jellyfin_logo(26)}
                        <span>{server_label}</span>
                    </button>
                    <nav class="jf-nav">
                        <button
                            class={classes!("jf-nav-link", (*route == Route::Favorites).then_some("active"))}
                            onclick={Callback::from({
                                let on_navigate = on_navigate.clone();
                                move |_| on_navigate.emit(Route::Favorites)
                            })}
                        >{icons::favorite(17)}<span>{"Favorites"}</span></button>
                        {
                            for user_views.iter().map(|lib| {
                                let lib_id = lib.id.clone();
                                let lib_title = lib.name.clone();
                                let is_active = matches!(
                                    &*route,
                                    Route::Library { parent_id, .. } if parent_id == &lib_id
                                );
                                let on_navigate = on_navigate.clone();
                                html! {
                                    <button
                                        class={classes!("jf-nav-link", is_active.then_some("active"))}
                                        onclick={Callback::from(move |_| on_navigate.emit(Route::Library {
                                            parent_id: lib_id.clone(),
                                            title: lib_title.clone(),
                                        }))}
                                    >
                                        {icons::library_icon(lib.collection_type.as_deref(), 17)}
                                        <span>{&lib.name}</span>
                                    </button>
                                }
                            })
                        }
                    </nav>
                </div>

                <div class="jf-header-right">
                    if crate::cast::cast_button_visible() {
                    <button
                        class={classes!("jf-icon-btn", crate::cast::connected_device_name().is_some().then_some("active"))}
                        title={crate::cast::connected_device_name().map(|d| format!("Casting to {d} (click to disconnect)")).unwrap_or_else(|| "Cast to device".to_string())}
                        onclick={Callback::from({
                            let show_toast = show_toast.clone();
                            move |_| {
                                let show_toast = show_toast.clone();
                                if let Some(dev) = crate::cast::connected_device_name() {
                                    crate::cast::stop_cast_session();
                                    show_toast.emit(format!("Disconnected from {dev}"));
                                } else {
                                    spawn_local(async move {
                                        match crate::cast::request_cast_session_on_demand().await {
                                            Ok(dev) => show_toast.emit(format!("Connected to {dev}")),
                                            Err(err) => {
                                                if let Some(msg) = crate::cast::session_error_message(&err) {
                                                    show_toast.emit(msg);
                                                }
                                            }
                                        }
                                    });
                                }
                            }
                        })}
                    >{if crate::cast::connected_device_name().is_some() { icons::cast_connected(20) } else { icons::cast(20) }}</button>
                    }
                    <button
                        class={classes!("jf-icon-btn", (*route == Route::SyncPlay).then_some("active"))}
                        title="SyncPlay"
                        onclick={Callback::from({
                            let on_navigate = on_navigate.clone();
                            move |_| on_navigate.emit(Route::SyncPlay)
                        })}
                    >{icons::groups(20)}</button>
                    <button
                        class={classes!("jf-icon-btn", (*route == Route::LiveTv).then_some("active"))}
                        title="Live TV"
                        onclick={Callback::from({
                            let on_navigate = on_navigate.clone();
                            move |_| on_navigate.emit(Route::LiveTv)
                        })}
                    >{icons::live_tv(20)}</button>
                    <button
                        class={classes!("jf-icon-btn", (*route == Route::Search).then_some("active"))}
                        title="Search"
                        onclick={Callback::from({
                            let on_navigate = on_navigate.clone();
                            move |_| on_navigate.emit(Route::Search)
                        })}
                    >{icons::search(20)}</button>
                    <button
                        class="jf-avatar"
                        title="User Menu"
                        aria-label="User Menu"
                        onclick={Callback::from({
                            let user_menu_open = user_menu_open.clone();
                            move |_| user_menu_open.set(!*user_menu_open)
                        })}
                    >
                        {
                            if let Some(url) = settings::load_user_avatar(&auth.user.id) {
                                html! { <img src={url} alt={auth.user.name.clone()} style="width:100%;height:100%;object-fit:cover;border-radius:50%;" /> }
                            } else {
                                icons::person(20)
                            }
                        }
                    </button>

                    {
                        if *user_menu_open {
                            html! {
                                <div class="jf-user-menu">
                                    <button
                                        class="jf-menu-item"
                                        onclick={Callback::from({
                                            let on_navigate = on_navigate.clone();
                                            move |_| on_navigate.emit(Route::Settings {
                                                section: Some("profile".to_string()),
                                            })
                                        })}
                                    >{icons::person(18)}<span>{"Profile"}</span></button>
                                    <button
                                        class="jf-menu-item"
                                        onclick={Callback::from({
                                            let on_navigate = on_navigate.clone();
                                            move |_| on_navigate.emit(Route::Settings { section: None })
                                        })}
                                    >{icons::settings(18)}<span>{"Settings"}</span></button>
                                    <div class="jf-menu-divider" />
                                    {
                                        if auth.user.policy.is_administrator {
                                            html! {
                                                <>
                                                    <button
                                                        class="jf-menu-item"
                                                        onclick={Callback::from({
                                                            let on_navigate = on_navigate.clone();
                                                            move |_| on_navigate.emit(Route::Dashboard {
                                                                tab: "dashboard".to_string(),
                                                            })
                                                        })}
                                                    >{icons::dashboard(18)}<span>{"Dashboard"}</span></button>
                                                    <button
                                                        class="jf-menu-item"
                                                        onclick={Callback::from({
                                                            let on_navigate = on_navigate.clone();
                                                            move |_| on_navigate.emit(Route::Dashboard {
                                                                tab: "libraries-metadata".to_string(),
                                                            })
                                                        })}
                                                    >{icons::edit(18)}<span>{"Metadata Manager"}</span></button>
                                                    <div class="jf-menu-divider" />
                                                </>
                                            }
                                        } else {
                                            html! {}
                                        }
                                    }
                                    <button
                                        class="jf-menu-item"
                                        onclick={Callback::from({
                                            let on_navigate = on_navigate.clone();
                                            move |_| on_navigate.emit(Route::QuickConnect)
                                        })}
                                    >{icons::quick_connect_icon(18)}<span>{"Quick Connect"}</span></button>
                                    <button class="jf-menu-item" onclick={on_logout}>
                                        {icons::logout(18)}<span>{"Sign Out"}</span>
                                    </button>
                                </div>
                            }
                        } else {
                            html! {}
                        }
                    }
                </div>
            </header>

            if let Some(taken) = (*taken_over).clone() {
                <TakenOverDialog
                    {taken}
                    on_close={Callback::from({
                        let taken_over = taken_over.clone();
                        move |()| taken_over.set(None)
                    })}
                />
            }

            {
                if let Some(msg) = (*toast).clone() {
                    html! {
                        <div style="position:fixed;bottom:18px;right:22px;z-index:200;background:#303030;border:1px solid rgba(255,255,255,0.14);color:#fff;padding:10px 16px;border-radius:4px;display:flex;gap:12px;align-items:center;box-shadow:0 6px 20px rgba(0,0,0,0.6);">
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
                    Route::Favorites => html! {
                        <LibraryGridView
                            key="favorites"
                            auth={auth.clone()}
                            title="Favorites"
                            query="Recursive=true&Filters=IsFavorite"
                            on_navigate={on_navigate.clone()}
                            on_play={on_play.clone()}
                        />
                    },
                    Route::Movies => html! {
                        <LibraryGridView
                            key="movies"
                            auth={auth.clone()}
                            title="Movies"
                            query="Recursive=true&IncludeItemTypes=Movie"
                            on_navigate={on_navigate.clone()}
                            on_play={on_play.clone()}
                        />
                    },
                    Route::Shows => html! {
                        <LibraryGridView
                            key="shows"
                            auth={auth.clone()}
                            title="Shows"
                            query="Recursive=true&IncludeItemTypes=Series"
                            on_navigate={on_navigate.clone()}
                            on_play={on_play.clone()}
                        />
                    },
                    Route::Music => html! {
                        <LibraryGridView
                            key="music"
                            auth={auth.clone()}
                            title="Music"
                            query="Recursive=true&IncludeItemTypes=MusicAlbum,Audio"
                            on_navigate={on_navigate.clone()}
                            on_play={on_play.clone()}
                        />
                    },
                    Route::Library { parent_id, title } => {
                        let key = format!("lib:{parent_id}");
                        let query = format!("ParentId={parent_id}&Recursive=false");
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
                                on_toast={show_toast.clone()}
                            />
                        }
                    }
                    Route::Person(name) => {
                        let key = name.clone();
                        html! {
                            <crate::person::PersonPage
                                key={key}
                                auth={auth.clone()}
                                name={name}
                                on_navigate={on_navigate.clone()}
                                on_play={on_play.clone()}
                                on_toast={show_toast.clone()}
                            />
                        }
                    }
                    Route::Video { .. } => html! {},
                    Route::Search => html! {
                        <SearchView auth={auth.clone()} on_navigate={on_navigate.clone()} />
                    },
                    Route::LiveTv => html! {
                        <LiveTvView auth={auth.clone()} />
                    },
                    Route::SyncPlay => html! {
                        <SyncPlayView auth={auth.clone()} />
                    },
                    Route::Settings { section } => html! {
                        <SettingsView
                            auth={auth.clone()}
                            section={section}
                            on_navigate={on_navigate.clone()}
                            on_toast={show_toast.clone()}
                        />
                    },
                    Route::QuickConnect => html! {
                        <QuickConnectView
                            auth={auth.clone()}
                            on_toast={show_toast.clone()}
                        />
                    },
                    Route::Dashboard { tab } => html! {
                        <AdminDashboardView
                            auth={auth.clone()}
                            active_tab={tab}
                            server_info={info.clone()}
                            on_navigate={on_navigate.clone()}
                            on_toast={show_toast}
                            on_libraries_changed={Callback::from({
                                let views_reload_tick = views_reload_tick.clone();
                                move |_| views_reload_tick.set(*views_reload_tick + 1)
                            })}
                        />
                    },
                }
            }
        </>
    }
}

#[derive(Properties, PartialEq)]
struct VideoRouteProps {
    auth: SessionAuth,
    item_id: String,
    audio_idx: Option<i32>,
    subtitle_idx: Option<i32>,
    restart: bool,
    on_taken_over: Callback<TakenOver>,
    on_switch_item: Callback<String>,
}

#[function_component(VideoRouteView)]
fn video_route_view(props: &VideoRouteProps) -> Html {
    // A playback taken over from another device brings its position, and mostly the item.
    let handoff = use_state(|| receive_handoff(&props.item_id));
    let item = use_state(|| (*handoff).as_ref().and_then(|h| h.item.clone()));
    let not_found = use_state(|| false);

    {
        let auth = props.auth.clone();
        let item_id = props.item_id.clone();
        let loaded = item.as_ref().is_some_and(|i| i.id == item_id);
        let item = item.clone();
        let not_found = not_found.clone();
        use_effect_with(item_id.clone(), move |_| {
            not_found.set(false);
            if loaded {
                return;
            }
            spawn_local(async move {
                match api::fetch_item(&auth, &item_id).await {
                    Ok(fetched) => item.set(Some(fetched)),
                    Err(e) if api::is_not_found(&e) => {
                        item.set(None);
                        not_found.set(true);
                    }
                    Err(_) => {}
                }
            });
        });
    }

    let fallback_detail_id = props.item_id.clone();
    match (*item).clone() {
        Some(loaded) => html! {
            <VideoPlayer
                auth={props.auth.clone()}
                item={loaded}
                initial_audio_index={props.audio_idx}
                initial_subtitle_index={props.subtitle_idx}
                restart={props.restart}
                start_secs={(*handoff).as_ref().filter(|h| h.item_id == props.item_id).map(|h| h.start_secs)}
                on_close={Callback::from(move |_| {
                    router::navigate_back_or(Route::ItemDetail(fallback_detail_id.clone()));
                })}
                on_taken_over={props.on_taken_over.clone()}
                on_switch_item={props.on_switch_item.clone()}
            />
        },
        None => html! {
            <div class="jf-player-root">
                <div class="jf-osd-top">
                    <button
                        type="button"
                        class="jf-osd-title-btn"
                        aria-label="Back"
                        onclick={Callback::from(move |e: MouseEvent| {
                            e.stop_propagation();
                            router::navigate_back_or(Route::ItemDetail(fallback_detail_id.clone()));
                        })}
                    >
                        {icons::arrow_back(22)}
                        <span>{"Back"}</span>
                    </button>
                </div>
                if *not_found {
                    <div class="jf-player-spinner-wrap" role="alert">
                        <div class="jf-error-banner">{"Item not found"}</div>
                    </div>
                } else {
                    <div class="jf-player-spinner-wrap" role="status" aria-label="Loading media">
                        <div class="jf-player-spinner" />
                    </div>
                }
            </div>
        },
    }
}

#[derive(Properties, PartialEq)]
struct AuthViewProps {
    server_name: String,
    on_login: Callback<SessionAuth>,
}

#[function_component(LoginView)]
fn login_view(props: &AuthViewProps) -> Html {
    let username = use_state(String::new);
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
                    {icons::jellyfin_logo(28)}
                    <div class="jf-auth-title">{if props.server_name.is_empty() { "Jellyfin" } else { &props.server_name }}</div>
                </div>
                <div class="jf-auth-sub">{"Please Sign In"}</div>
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
    token_required: bool,
    on_done: Callback<SessionAuth>,
}

#[function_component(SetupWizard)]
fn setup_wizard(props: &SetupProps) -> Html {
    let username = use_state(String::new);
    let password = use_state(String::new);
    let setup_token = use_state(String::new);
    let error = use_state(|| Option::<String>::None);

    let on_submit = {
        let username = username.clone();
        let password = password.clone();
        let setup_token = setup_token.clone();
        let token_required = props.token_required;
        let error = error.clone();
        let on_done = props.on_done.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let u = (*username).clone();
            let p = (*password).clone();
            let t = (*setup_token).clone();
            let error = error.clone();
            let on_done = on_done.clone();
            spawn_local(async move {
                if let Err(err) = api::complete_startup(&u, &p, token_required.then_some(t.as_str())).await {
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
                <div style="display:flex;align-items:center;gap:10px;margin-bottom:10px;">
                    {icons::jellyfin_logo(28)}
                    <div class="jf-auth-title">{"Welcome to "}{&props.server_name}</div>
                </div>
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
                {
                    if props.token_required {
                        let setup_token = setup_token.clone();
                        html! {
                            <div class="jf-field">
                                <label>{"Setup token"}</label>
                                <input
                                    class="jf-input"
                                    type="text"
                                    autocomplete="off"
                                    value={(*setup_token).clone()}
                                    oninput={Callback::from(move |e: InputEvent| {
                                        let i: HtmlInputElement = e.target_unchecked_into();
                                        setup_token.set(i.value());
                                    })}
                                />
                                <div style="font-size:12px;opacity:0.7;margin-top:4px;">{"Shown in the server log"}</div>
                            </div>
                        }
                    } else {
                        html! {}
                    }
                }
                <button class="jf-grad-btn" type="submit">{"Finish Setup"}</button>
            </form>
        </div>
    }
}

#[derive(Properties, PartialEq)]
struct HomeProps {
    auth: SessionAuth,
    on_navigate: Callback<Route>,
    on_play: Callback<(String, Option<i32>, Option<i32>, bool)>,
}

fn scroll_row(node: &NodeRef, delta_x: f64) {
    if let Some(el) = node.cast::<web_sys::Element>() {
        el.scroll_by_with_x_and_y(delta_x, 0.0);
    }
}

#[function_component(HomeView)]
fn home_view(props: &HomeProps) -> Html {
    let image_token = props.auth.image_token.as_deref();
    let loading = use_state(|| true);
    let views = use_state(Vec::<BaseItemDto>::new);
    let resume = use_state(Vec::<BaseItemDto>::new);
    let next_up = use_state(Vec::<BaseItemDto>::new);
    let latest_movies = use_state(Vec::<BaseItemDto>::new);
    let latest_shows = use_state(Vec::<BaseItemDto>::new);

    let resume_row_ref = use_node_ref();
    let next_up_row_ref = use_node_ref();
    let movies_row_ref = use_node_ref();
    let shows_row_ref = use_node_ref();

    {
        let auth = props.auth.clone();
        let loading = loading.clone();
        let views = views.clone();
        let resume = resume.clone();
        let next_up = next_up.clone();
        let latest_movies = latest_movies.clone();
        let latest_shows = latest_shows.clone();
        use_effect_with(auth.user.id.clone(), move |_| {
            loading.set(true);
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
                if let Ok(m) = api::fetch_latest_movies(&auth).await {
                    latest_movies.set(m);
                }
                if let Ok(s) = api::fetch_latest_shows(&auth).await {
                    latest_shows.set(s);
                }
                loading.set(false);
            });
            || ()
        });
    }

    // Shown at once: what plays elsewhere doesn't wait for the shelves.
    let elsewhere = html! { <ElsewhereOffers auth={props.auth.clone()} on_play={props.on_play.clone()} /> };

    if *loading {
        return html! {
            <main class="jf-main">
                {elsewhere}
                <div>{icons::page_spinner("Loading home")}</div>
            </main>
        };
    }

    let sample_movie_id = latest_movies.first().map(|i| i.id.clone());
    let sample_show_id = latest_shows
        .first()
        .or_else(|| next_up.first())
        .map(|i| i.id.clone());

    html! {
        <main class="jf-main">
            {elsewhere}
            <div>
            <section class="jf-section">
                <div class="jf-section-head">
                    <h2 class="jf-section-title">{"My Media"}</h2>
                </div>
                <div class="jf-row">
                    {
                        for views.iter().map(|v| {
                            let title = v.name.clone();
                            let parent_id = v.id.clone();
                            let on_navigate = props.on_navigate.clone();
                            let cover_id = match v.collection_type.as_deref() {
                                Some("movies") => sample_movie_id.clone(),
                                Some("tvshows") => sample_show_id.clone(),
                                Some("mixed") | None => sample_show_id.clone().or_else(|| sample_movie_id.clone()),
                                _ => None,
                            };
                            let has_cover = cover_id.is_some();
                            html! {
                                <div
                                    class="jf-media-card"
                                    onclick={Callback::from(move |_| on_navigate.emit(Route::Library {
                                        parent_id: parent_id.clone(),
                                        title: title.clone(),
                                    }))}
                                >
                                    <div class={classes!("jf-media-thumb", (!has_cover).then_some("jf-lib-card-teal"))}>
                                        {
                                            if let Some(cid) = cover_id {
                                                let img = api::image_url_sized(
                                                    &cid,
                                                    "Primary",
                                                    image_token,
                                                    None,
                                                    Some(480),
                                                    None,
                                                );
                                                html! {
                                                    <>
                                                        <img src={img} alt={v.name.clone()} loading="lazy" />
                                                        <span class="jf-media-overlay">{&v.name}</span>
                                                    </>
                                                }
                                            } else {
                                                html! {
                                                    <span class="jf-lib-teal-icon">
                                                        {icons::library_icon(v.collection_type.as_deref(), 48)}
                                                    </span>
                                                }
                                            }
                                        }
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
                    let left_ref = resume_row_ref.clone();
                    let right_ref = resume_row_ref.clone();
                    html! {
                        <section class="jf-section">
                            <div class="jf-section-head">
                                <h2 class="jf-section-title">{"Continue Watching"}</h2>
                                <div class="jf-scroll-arrows">
                                    <button class="jf-scroll-btn" title="Scroll Left" onclick={Callback::from(move |_| scroll_row(&left_ref, -600.0))}>{icons::chevron_left(20)}</button>
                                    <button class="jf-scroll-btn" title="Scroll Right" onclick={Callback::from(move |_| scroll_row(&right_ref, 600.0))}>{icons::chevron_right(20)}</button>
                                </div>
                            </div>
                            <div ref={resume_row_ref} class="jf-row">
                                {
                                    for resume.iter().map(|item| render_landscape_card(
                                        item,
                                        image_token,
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
                    let left_ref = next_up_row_ref.clone();
                    let right_ref = next_up_row_ref.clone();
                    let on_nav = props.on_navigate.clone();
                    html! {
                        <section class="jf-section">
                            <div class="jf-section-head">
                                <button
                                    class="jf-section-title-btn"
                                    onclick={Callback::from(move |_| on_nav.emit(Route::Shows))}
                                >
                                    <span>{"Next Up"}</span>
                                    {icons::chevron_right(20)}
                                </button>
                                <div class="jf-scroll-arrows">
                                    <button class="jf-scroll-btn" title="Scroll Left" onclick={Callback::from(move |_| scroll_row(&left_ref, -600.0))}>{icons::chevron_left(20)}</button>
                                    <button class="jf-scroll-btn" title="Scroll Right" onclick={Callback::from(move |_| scroll_row(&right_ref, 600.0))}>{icons::chevron_right(20)}</button>
                                </div>
                            </div>
                            <div ref={next_up_row_ref} class="jf-row">
                                {
                                    for next_up.iter().map(|item| render_landscape_card(
                                        item,
                                        image_token,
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
                if !latest_movies.is_empty() {
                    let left_ref = movies_row_ref.clone();
                    let right_ref = movies_row_ref.clone();
                    let on_nav = props.on_navigate.clone();
                    html! {
                        <section class="jf-section">
                            <div class="jf-section-head">
                                <button
                                    class="jf-section-title-btn"
                                    onclick={Callback::from(move |_| on_nav.emit(Route::Movies))}
                                >
                                    <span>{"Recently Added in Movies"}</span>
                                    {icons::chevron_right(20)}
                                </button>
                                <div class="jf-scroll-arrows">
                                    <button class="jf-scroll-btn" title="Scroll Left" onclick={Callback::from(move |_| scroll_row(&left_ref, -600.0))}>{icons::chevron_left(20)}</button>
                                    <button class="jf-scroll-btn" title="Scroll Right" onclick={Callback::from(move |_| scroll_row(&right_ref, 600.0))}>{icons::chevron_right(20)}</button>
                                </div>
                            </div>
                            <div ref={movies_row_ref} class="jf-row">
                                {
                                    for latest_movies.iter().map(|item| render_shelf_poster_card(
                                        item,
                                        image_token,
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
                if !latest_shows.is_empty() {
                    let left_ref = shows_row_ref.clone();
                    let right_ref = shows_row_ref.clone();
                    let on_nav = props.on_navigate.clone();
                    html! {
                        <section class="jf-section">
                            <div class="jf-section-head">
                                <button
                                    class="jf-section-title-btn"
                                    onclick={Callback::from(move |_| on_nav.emit(Route::Shows))}
                                >
                                    <span>{"Recently Added in Shows"}</span>
                                    {icons::chevron_right(20)}
                                </button>
                                <div class="jf-scroll-arrows">
                                    <button class="jf-scroll-btn" title="Scroll Left" onclick={Callback::from(move |_| scroll_row(&left_ref, -600.0))}>{icons::chevron_left(20)}</button>
                                    <button class="jf-scroll-btn" title="Scroll Right" onclick={Callback::from(move |_| scroll_row(&right_ref, 600.0))}>{icons::chevron_right(20)}</button>
                                </div>
                            </div>
                            <div ref={shows_row_ref} class="jf-row">
                                {
                                    for latest_shows.iter().map(|item| render_shelf_poster_card(
                                        item,
                                        image_token,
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
            </div>
        </main>
    }
}

pub(crate) fn render_shelf_poster_card(
    item: &BaseItemDto,
    image_token: Option<&str>,
    on_navigate: Callback<Route>,
    on_play: Callback<(String, Option<i32>, Option<i32>, bool)>,
) -> Html {
    let id = item.id.clone();
    let play_id = item.id.clone();
    let img = api::item_image_url_sized(item, "Primary", image_token, Some(480), None);
    let pct = item.progress_pct();
    let played = item.user_data.as_ref().map(|u| u.played).unwrap_or(false);
    let playable = matches!(item.item_type.as_str(), "Movie" | "Episode" | "Audio") && crate::models::is_playable(item);
    let sub_line = item
        .production_year
        .map(|y| {
            if item.item_type == "Series" {
                format!("{y} - Present")
            } else {
                y.to_string()
            }
        })
        .unwrap_or_default();

    html! {
        <div
            class="jf-shelf-poster-card"
            onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
        >
            <div class="jf-poster-box">
                <img src={img} alt={item.name.clone()} loading="lazy" />
                {
                    if playable {
                        html! {
                            <div class="jf-card-hover-overlay">
                                <button
                                    class="jf-overlay-play-btn"
                                    title="Play"
                                    onclick={Callback::from(move |e: MouseEvent| {
                                        e.stop_propagation();
                                        on_play.emit((play_id.clone(), None, None, false));
                                    })}
                                >{icons::play_arrow(26)}</button>
                            </div>
                        }
                    } else {
                        html! {}
                    }
                }
                {
                    if played {
                        html! { <span class="jf-badge">{icons::check(14)}</span> }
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
            <div class="jf-card-caption">{&item.name}</div>
            <div class="jf-card-sub">{sub_line}</div>
        </div>
    }
}

fn render_landscape_card(
    item: &BaseItemDto,
    image_token: Option<&str>,
    on_navigate: Callback<Route>,
    on_play: Callback<(String, Option<i32>, Option<i32>, bool)>,
) -> Html {
    let id = item.id.clone();
    let play_id = item.id.clone();
    let img = api::item_image_url_sized(item, "Primary", image_token, Some(480), None);
    let pct = item.progress_pct();
    let played = item.user_data.as_ref().map(|u| u.played).unwrap_or(false);
    let playable = matches!(item.item_type.as_str(), "Movie" | "Episode" | "Audio") && crate::models::is_playable(item);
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
                {
                    if playable {
                        html! {
                            <div class="jf-card-hover-overlay">
                                <button
                                    class="jf-overlay-play-btn"
                                    title="Play"
                                    onclick={Callback::from(move |e: MouseEvent| {
                                        e.stop_propagation();
                                        on_play.emit((play_id.clone(), None, None, false));
                                    })}
                                >{icons::play_arrow(26)}</button>
                            </div>
                        }
                    } else {
                        html! {}
                    }
                }
                { if played { html! { <span class="jf-badge">{icons::check(14)}</span> } } else { html! {} } }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibFilter {
    All,
    Unplayed,
    Played,
    Favorites,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibSort {
    NameAsc,
    NameDesc,
    YearDesc,
    RatingDesc,
}

#[derive(Properties, PartialEq)]
struct LibraryGridProps {
    auth: SessionAuth,
    title: String,
    query: String,
    on_navigate: Callback<Route>,
    on_play: Callback<(String, Option<i32>, Option<i32>, bool)>,
}

#[function_component(LibraryGridView)]
fn library_grid_view(props: &LibraryGridProps) -> Html {
    let image_token = props.auth.image_token.as_deref();
    let loading = use_state(|| true);
    let items = use_state(Vec::<BaseItemDto>::new);
    let filter = use_state(|| LibFilter::All);
    let sort = use_state(|| LibSort::NameAsc);
    let alpha = use_state(|| Option::<char>::None);
    let list_view = use_state(|| false);
    let open_dropdown = use_state(|| Option::<&'static str>::None);

    {
        let auth = props.auth.clone();
        let query = props.query.clone();
        let loading = loading.clone();
        let items = items.clone();
        use_effect_with(query.clone(), move |_| {
            loading.set(true);
            items.set(Vec::new());
            spawn_local(async move {
                if let Ok(res) = api::fetch_items(&auth, &query).await {
                    items.set(res.items);
                }
                loading.set(false);
            });
            || ()
        });
    }

    if *loading {
        return html! {
            <main class="jf-main">
                {icons::page_spinner("Loading library")}
            </main>
        };
    }

    let mut filtered: Vec<&BaseItemDto> = items
        .iter()
        .filter(|i| match *filter {
            LibFilter::All => true,
            LibFilter::Unplayed => !i.user_data.as_ref().map(|u| u.played).unwrap_or(false),
            LibFilter::Played => i.user_data.as_ref().map(|u| u.played).unwrap_or(false),
            LibFilter::Favorites => i.user_data.as_ref().map(|u| u.is_favorite).unwrap_or(false),
        })
        .filter(|i| match *alpha {
            None => true,
            Some('#') => i
                .name
                .chars()
                .next()
                .map(|c| !c.is_ascii_alphabetic())
                .unwrap_or(true),
            Some(ch) => i
                .name
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase() == ch)
                .unwrap_or(false),
        })
        .collect();

    match *sort {
        LibSort::NameAsc => filtered.sort_by(|a, b| {
            a.name
                .bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(b.name.bytes().map(|c| c.to_ascii_lowercase()))
        }),
        LibSort::NameDesc => filtered.sort_by(|a, b| {
            b.name
                .bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(a.name.bytes().map(|c| c.to_ascii_lowercase()))
        }),
        LibSort::YearDesc => filtered.sort_by_key(|a| std::cmp::Reverse(a.production_year)),
        LibSort::RatingDesc => filtered.sort_by(|a, b| {
            b.community_rating
                .unwrap_or(0.0)
                .total_cmp(&a.community_rating.unwrap_or(0.0))
        }),
    }

    let first_playable_id = filtered
        .iter()
        .find(|i| matches!(i.item_type.as_str(), "Movie" | "Episode" | "Audio"))
        .map(|i| i.id.clone());
    let has_active_filter = *filter != LibFilter::All || alpha.is_some();

    let alphabet: Vec<char> = std::iter::once('#').chain('A'..='Z').collect();

    html! {
        <main class="jf-main">
            <div class="jf-lib-toolbar">
                <div class="jf-grid-title-group">
                    <h1 class="jf-grid-title">{&props.title}</h1>
                    <span class="jf-count-pill">{filtered.len()}</span>
                    {
                        if has_active_filter {
                            let filter = filter.clone();
                            let alpha = alpha.clone();
                            html! {
                                <button
                                    class="jf-nav-link active"
                                    onclick={Callback::from(move |_| {
                                        filter.set(LibFilter::All);
                                        alpha.set(None);
                                    })}
                                >{"Reset Filters"}</button>
                            }
                        } else {
                            html! {}
                        }
                    }
                </div>

                <div class="jf-lib-controls">
                    {
                        if let Some(first_id) = first_playable_id {
                            let on_play = props.on_play.clone();
                            let first_id2 = first_id.clone();
                            let on_play2 = props.on_play.clone();
                            html! {
                                <div class="jf-btn-group">
                                    <button
                                        class="jf-btn-primary"
                                        onclick={Callback::from(move |_| on_play.emit((first_id.clone(), None, None, false)))}
                                    >{icons::play_arrow(18)}<span>{"Play All"}</span></button>
                                    <button
                                        class="jf-btn-primary"
                                        title="Shuffle"
                                        onclick={Callback::from(move |_| on_play2.emit((first_id2.clone(), None, None, false)))}
                                    >{icons::shuffle(18)}</button>
                                </div>
                            }
                        } else {
                            html! {}
                        }
                    }

                    <button
                        class={classes!("jf-icon-btn", (*filter != LibFilter::All).then_some("active"))}
                        title="Filter"
                        onclick={Callback::from({
                            let open_dropdown = open_dropdown.clone();
                            move |_| open_dropdown.set(if *open_dropdown == Some("filter") { None } else { Some("filter") })
                        })}
                    >{icons::filter_list(20)}</button>
                    <button
                        class={classes!("jf-icon-btn", (*open_dropdown == Some("sort")).then_some("active"))}
                        title="Sort"
                        onclick={Callback::from({
                            let open_dropdown = open_dropdown.clone();
                            move |_| open_dropdown.set(if *open_dropdown == Some("sort") { None } else { Some("sort") })
                        })}
                    >{icons::sort(20)}</button>
                    <button
                        class="jf-icon-btn"
                        title={if *list_view { "Grid View" } else { "List View" }}
                        onclick={Callback::from({
                            let list_view = list_view.clone();
                            move |_| list_view.set(!*list_view)
                        })}
                    >{if *list_view { icons::view_module(20) } else { icons::view_list(20) }}</button>

                    {
                        if *open_dropdown == Some("filter") {
                            let opts = [
                                (LibFilter::All, "All Items"),
                                (LibFilter::Unplayed, "Unplayed"),
                                (LibFilter::Played, "Played"),
                                (LibFilter::Favorites, "Favorites"),
                            ];
                            html! {
                                <div class="jf-dropdown">
                                    {
                                        for opts.iter().map(|&(f, lbl)| {
                                            let filter_st = filter.clone();
                                            let open_dropdown = open_dropdown.clone();
                                            let active = *filter == f;
                                            html! {
                                                <button
                                                    class={classes!("jf-menu-item", active.then_some("active"))}
                                                    onclick={Callback::from(move |_| {
                                                        filter_st.set(f);
                                                        open_dropdown.set(None);
                                                    })}
                                                ><span>{lbl}</span></button>
                                            }
                                        })
                                    }
                                </div>
                            }
                        } else if *open_dropdown == Some("sort") {
                            let opts = [
                                (LibSort::NameAsc, "Name (A–Z)"),
                                (LibSort::NameDesc, "Name (Z–A)"),
                                (LibSort::YearDesc, "Release Year"),
                                (LibSort::RatingDesc, "Community Rating"),
                            ];
                            html! {
                                <div class="jf-dropdown">
                                    {
                                        for opts.iter().map(|&(s, lbl)| {
                                            let sort_st = sort.clone();
                                            let open_dropdown = open_dropdown.clone();
                                            let active = *sort == s;
                                            html! {
                                                <button
                                                    class={classes!("jf-menu-item", active.then_some("active"))}
                                                    onclick={Callback::from(move |_| {
                                                        sort_st.set(s);
                                                        open_dropdown.set(None);
                                                    })}
                                                ><span>{lbl}</span></button>
                                            }
                                        })
                                    }
                                </div>
                            }
                        } else {
                            html! {}
                        }
                    }
                </div>
            </div>

            <div class="jf-lib-body">
                <div class="jf-lib-content">
                    {
                        if filtered.is_empty() {
                            html! { <div style="color:#a8a8a8;padding:32px 0;">{"No items found in this view."}</div> }
                        } else if *list_view {
                            html! {
                                <div class="jf-episode-list">
                                    {
                                        for filtered.iter().map(|item| {
                                            let id = item.id.clone();
                                            let img = api::item_image_url_sized(
                                                item, "Primary", image_token, Some(300), None,
                                            );
                                            let on_navigate = props.on_navigate.clone();
                                            html! {
                                                <div
                                                    class="jf-episode-row"
                                                    onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
                                                >
                                                    <div class="jf-episode-thumb">
                                                        <img src={img} alt={item.name.clone()} loading="lazy" />
                                                    </div>
                                                    <div class="jf-episode-info">
                                                        <div class="jf-episode-name">{&item.name}</div>
                                                        <div class="jf-episode-meta">
                                                            <span>{&item.item_type}</span>
                                                            { if let Some(y) = item.production_year { html! { <span>{y}</span> } } else { html! {} } }
                                                        </div>
                                                    </div>
                                                </div>
                                            }
                                        })
                                    }
                                </div>
                            }
                        } else {
                            html! {
                                <div class="jf-poster-grid">
                                    {
                                        for filtered.iter().map(|item| {
                                            let id = item.id.clone();
                                            let play_id = item.id.clone();
                                            let img = api::item_image_url_sized(
                                                item, "Primary", image_token, Some(300), None,
                                            );
                                            let on_navigate = props.on_navigate.clone();
                                            let on_play = props.on_play.clone();
                                            let playable = matches!(item.item_type.as_str(), "Movie" | "Episode" | "Audio") && crate::models::is_playable(item);
                                            let played = item.user_data.as_ref().map(|u| u.played).unwrap_or(false);
                                            html! {
                                                <div
                                                    class="jf-poster-card"
                                                    onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
                                                >
                                                    <div class="jf-poster-box">
                                                        <img src={img} alt={item.name.clone()} loading="lazy" />
                                                        {
                                                            if playable {
                                                                html! {
                                                                    <div class="jf-card-hover-overlay">
                                                                        <button
                                                                            class="jf-overlay-play-btn"
                                                                            title="Play"
                                                                            onclick={Callback::from(move |e: MouseEvent| {
                                                                                e.stop_propagation();
                                                                                on_play.emit((play_id.clone(), None, None, false));
                                                                            })}
                                                                        >{icons::play_arrow(26)}</button>
                                                                    </div>
                                                                }
                                                            } else {
                                                                html! {}
                                                            }
                                                        }
                                                        {
                                                            if played {
                                                                html! { <span class="jf-badge">{icons::check(14)}</span> }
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
                </div>

                <div class="jf-alpha-picker" aria-label="Alphabet filter">
                    {
                        for alphabet.iter().map(|&ch| {
                            let active = *alpha == Some(ch);
                            let alpha = alpha.clone();
                            html! {
                                <button
                                    class={classes!("jf-alpha-btn", active.then_some("active"))}
                                    onclick={Callback::from(move |_| {
                                        if active {
                                            alpha.set(None);
                                        } else {
                                            alpha.set(Some(ch));
                                        }
                                    })}
                                >{ch}</button>
                            }
                        })
                    }
                </div>
            </div>
        </main>
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailModal {
    None,
    RefreshMetadata,
    EditMetadata,
    EditImages,
    MediaInfo,
    ConfirmDelete,
    Identify,
    /// The remote image picker, for the type chosen in Edit Images.
    ImagePicker,
}

#[derive(Properties, PartialEq)]
struct ItemDetailProps {
    auth: SessionAuth,
    item_id: String,
    on_navigate: Callback<Route>,
    on_play: Callback<(String, Option<i32>, Option<i32>, bool)>,
    on_toast: Callback<String>,
}

#[function_component(ItemDetailView)]
fn item_detail_view(props: &ItemDetailProps) -> Html {
    let image_token = props.auth.image_token.as_deref();
    let item = use_state(|| Option::<BaseItemDto>::None);
    let not_found = use_state(|| false);
    let seasons = use_state(Vec::<BaseItemDto>::new);
    let episodes = use_state(Vec::<BaseItemDto>::new);
    let series_first_ep = use_state(|| Option::<String>::None);
    let inherited_people = use_state(Vec::<PersonDto>::new);
    let inherited_genres = use_state(Vec::<String>::new);
    let more_from_season = use_state(Vec::<BaseItemDto>::new);
    let similar = use_state(Vec::<BaseItemDto>::new);
    let cast_row_ref = use_node_ref();
    let season_more_ref = use_node_ref();
    let similar_row_ref = use_node_ref();
    let selected_audio = use_state(|| Option::<i32>::None);
    let selected_sub = use_state(|| Option::<i32>::None);
    let reload_tick = use_state(|| 0u32);
    let img_bust = use_state(|| 0u32);
    let more_open = use_state(|| false);
    // (item id, item token) for the Download link, minted when the More menu opens.
    let download_token = use_state(|| Option::<(String, String)>::None);
    let modal = use_state(|| DetailModal::None);
    // The delete dialog's "Keep the files on disk".
    let delete_keep_files = use_state(|| false);

    // Refresh metadata dialog state
    let refresh_mode = use_state(|| "Default".to_string());
    let replace_images = use_state(|| true);
    let refreshing = use_state(|| false);

    // Edit metadata form state
    let edit_name = use_state(String::new);
    let edit_overview = use_state(String::new);
    let edit_year = use_state(String::new);
    let edit_rating = use_state(String::new);
    let edit_genres = use_state(String::new);
    let edit_locked = use_state(|| false);
    let edit_display_order = use_state(String::new);
    let edit_ids = use_state(Vec::<crate::models::ProviderIdRow>::new);
    let edit_orders = use_state(Vec::<crate::models::DisplayOrderInfo>::new);

    // Edit images form state
    let img_url_input = use_state(String::new);
    let img_type_select = use_state(|| "Primary".to_string());

    {
        let auth = props.auth.clone();
        let item_id = props.item_id.clone();
        let item_st = item.clone();
        let seasons_st = seasons.clone();
        let episodes_st = episodes.clone();
        let series_first_ep_st = series_first_ep.clone();
        let inherited_people_st = inherited_people.clone();
        let inherited_genres_st = inherited_genres.clone();
        let more_from_season_st = more_from_season.clone();
        let similar_st = similar.clone();
        let selected_audio = selected_audio.clone();
        let selected_sub = selected_sub.clone();
        let not_found = not_found.clone();
        use_effect_with((item_id.clone(), *reload_tick), move |_| {
            not_found.set(false);
            spawn_local(async move {
                let fetched = api::fetch_item(&auth, &item_id).await;
                if let Err(e) = &fetched
                    && api::is_not_found(e)
                {
                    item_st.set(None);
                    not_found.set(true);
                }
                if let Ok(fetched) = fetched {
                    let default_audio = fetched
                        .media_streams
                        .iter()
                        .filter(|s| s.stream_type == "Audio")
                        .find(|s| s.is_default)
                        .or_else(|| fetched.media_streams.iter().find(|s| s.stream_type == "Audio"))
                        .map(|s| s.index);
                    selected_audio.set(default_audio);
                    let prefs = api::load_subtitle_prefs();
                    selected_sub.set(api::select_default_subtitle(&fetched.media_streams, &prefs));

                    match fetched.item_type.as_str() {
                        "Series" => {
                            if let Ok(s) = api::fetch_seasons(&auth, &fetched.id).await {
                                seasons_st.set(s);
                            }
                            if let Ok(eps) = api::fetch_episodes(&auth, &fetched.id, None).await {
                                series_first_ep_st.set(eps.first().map(|e| e.id.clone()));
                            }
                            episodes_st.set(Vec::new());
                            more_from_season_st.set(Vec::new());
                            inherited_people_st.set(Vec::new());
                            inherited_genres_st.set(Vec::new());
                        }
                        "Season" => {
                            seasons_st.set(Vec::new());
                            series_first_ep_st.set(None);
                            more_from_season_st.set(Vec::new());
                            inherited_genres_st.set(Vec::new());
                            if let Some(sid) = &fetched.series_id {
                                if let Ok(eps) =
                                    api::fetch_episodes(&auth, sid, Some(&fetched.id)).await
                                {
                                    episodes_st.set(eps);
                                }
                                if fetched.people.is_empty()
                                    && let Ok(parent_series) = api::fetch_item(&auth, sid).await
                                {
                                    inherited_people_st.set(parent_series.people);
                                } else {
                                    inherited_people_st.set(Vec::new());
                                }
                            }
                        }
                        "Episode" => {
                            seasons_st.set(Vec::new());
                            episodes_st.set(Vec::new());
                            series_first_ep_st.set(None);
                            if let Some(sid) = &fetched.series_id {
                                if let Ok(eps) = api::fetch_episodes(
                                    &auth,
                                    sid,
                                    fetched.season_id.as_deref(),
                                )
                                .await
                                {
                                    more_from_season_st.set(eps);
                                } else {
                                    more_from_season_st.set(Vec::new());
                                }
                                if let Ok(parent_series) = api::fetch_item(&auth, sid).await {
                                    inherited_people_st.set(parent_series.people);
                                    inherited_genres_st.set(parent_series.genres);
                                } else {
                                    inherited_people_st.set(Vec::new());
                                    inherited_genres_st.set(Vec::new());
                                }
                            }
                        }
                        _ => {
                            seasons_st.set(Vec::new());
                            episodes_st.set(Vec::new());
                            series_first_ep_st.set(None);
                            more_from_season_st.set(Vec::new());
                            inherited_people_st.set(Vec::new());
                            inherited_genres_st.set(Vec::new());
                        }
                    }
                    if matches!(fetched.item_type.as_str(), "Series" | "Movie")
                        && let Ok(sim) = api::fetch_similar(&auth, &fetched.id).await
                    {
                        similar_st.set(sim);
                    } else {
                        similar_st.set(Vec::new());
                    }
                    item_st.set(Some(fetched));
                }
            });
            || ()
        });
    }

    let Some(cur) = (*item).clone() else {
        if *not_found {
            return html! {
                <main class="jf-main">
                    <div class="jf-error-banner" role="alert">{"Item not found"}</div>
                    <button
                        type="button"
                        class="jf-btn jf-btn-secondary"
                        onclick={Callback::from(|_| router::navigate_back_or(Route::Home))}
                    >{"Back"}</button>
                </main>
            };
        }
        return html! {
            <main class="jf-main">
                {icons::page_spinner("Loading item details")}
            </main>
        };
    };

    // Match official Jellyfin: on Episode Detail pages, the tall 2:3 left poster shows the
    // Season (or Series) portrait cover while the backdrop uses the Episode/Series image.
    let poster_owner_id = if cur.item_type == "Episode" {
        cur.season_id
            .as_deref()
            .or(cur.series_id.as_deref())
            .unwrap_or(&cur.id)
    } else {
        &cur.id
    };
    let poster_tag = if poster_owner_id == cur.id.as_str() {
        cur.image_tags.get("Primary").map(|s| s.as_str())
    } else {
        None
    };
    let primary_img = format!(
        "{}&v={}",
        api::image_url_sized(
            poster_owner_id,
            "Primary",
            image_token,
            poster_tag,
            Some(440),
            None,
        ),
        *img_bust
    );
    let backdrop_img = format!(
        "{}&v={}",
        api::item_image_url_sized(&cur, "Backdrop", image_token, Some(1280), None),
        *img_bust
    );
    let is_fav = cur.user_data.as_ref().map(|u| u.is_favorite).unwrap_or(false);
    let is_played = cur.user_data.as_ref().map(|u| u.played).unwrap_or(false);
    let is_playable_file = matches!(cur.item_type.as_str(), "Movie" | "Episode" | "Audio") && crate::models::is_playable(&cur);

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

    let playable_id = match cur.item_type.as_str() {
        "Movie" | "Episode" | "Audio" if crate::models::is_playable(&cur) => Some(cur.id.clone()),
        "Season" => episodes.iter().find(|e| crate::models::is_playable(e)).map(|e| e.id.clone()),
        "Series" => (*series_first_ep).clone(),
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

    let ends_at = format_item_ends_at(cur.run_time_ticks);
    let (people_to_show, people_owner_id): (&[PersonDto], &str) = if !cur.people.is_empty() {
        (&cur.people, cur.id.as_str())
    } else {
        (
            &inherited_people,
            cur.series_id.as_deref().unwrap_or(cur.id.as_str()),
        )
    };
    let person_image = |idx: usize| api::person_image_url(people_owner_id, idx, image_token);
    let genres_to_show: &[String] = if !cur.genres.is_empty() {
        &cur.genres
    } else {
        &inherited_genres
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
                            {
                                if let (Some(series_name), Some(series_id)) = (&cur.series_name, &cur.series_id) {
                                    let sid = series_id.clone();
                                    let on_navigate = props.on_navigate.clone();
                                    html! {
                                        <div class="jf-detail-title">
                                            <button
                                                class="jf-crumb-link"
                                                onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(sid.clone())))}
                                            >{series_name}</button>
                                        </div>
                                    }
                                } else {
                                    html! { <div class="jf-detail-title">{&cur.name}</div> }
                                }
                            }
                            {
                                if cur.item_type == "Season" {
                                    html! { <div class="jf-detail-subtitle">{&cur.name}</div> }
                                } else if cur.item_type == "Episode" {
                                    let ep_label = match cur.index_number {
                                        Some(n) => format!("{n}. {}", cur.name),
                                        None => cur.name.clone(),
                                    };
                                    html! {
                                        <div class="jf-detail-subtitle">
                                            {
                                                if let (Some(season_id), Some(snum)) = (&cur.season_id, cur.parent_index_number) {
                                                    let sid = season_id.clone();
                                                    let on_navigate = props.on_navigate.clone();
                                                    html! {
                                                        <>
                                                            <button
                                                                class="jf-crumb-link"
                                                                onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(sid.clone())))}
                                                            >{format!("Season {snum}")}</button>
                                                            <span>{format!(" - {ep_label}")}</span>
                                                        </>
                                                    }
                                                } else {
                                                    html! { <span>{ep_label}</span> }
                                                }
                                            }
                                        </div>
                                    }
                                } else {
                                    html! {}
                                }
                            }
                            <div class="jf-detail-meta">
                                {
                                    if let Some(y) = cur.production_year {
                                        let yr = if cur.item_type == "Series" {
                                            format!("{y} - Present")
                                        } else {
                                            y.to_string()
                                        };
                                        html! { <span>{yr}</span> }
                                    } else {
                                        html! {}
                                    }
                                }
                                { if let Some(rt) = cur.runtime_minutes_label() { html! { <span>{rt}</span> } } else { html! {} } }
                                { if let Some(r) = &cur.official_rating { html! { <span class="jf-rating-tag">{r}</span> } } else { html! {} } }
                                {
                                    if let Some(cr) = cur.community_rating {
                                        html! {
                                            <span class="jf-star-rating">
                                                {icons::star(14)}
                                                <span>{format!("{cr:.1}")}</span>
                                            </span>
                                        }
                                    } else {
                                        html! {}
                                    }
                                }
                                { if let Some(ea) = ends_at { html! { <span>{ea}</span> } } else { html! {} } }
                            </div>
                        </div>

                        <div class="jf-detail-actions">
                            {
                                if let Some(target_id) = playable_id {
                                    let on_play = props.on_play.clone();
                                    let on_restart = props.on_play.clone();
                                    let target_restart = target_id.clone();
                                    let a = *selected_audio;
                                    let s = *selected_sub;
                                    html! {
                                        <>
                                            <button
                                                class="jf-action-circle play"
                                                title="Play"
                                                onclick={Callback::from(move |_| on_play.emit((target_id.clone(), a, s, false)))}
                                            >{icons::play_arrow(22)}</button>
                                            <button
                                                class="jf-action-circle"
                                                title="Restart from beginning"
                                                aria-label="Restart from beginning"
                                                onclick={Callback::from(move |_| on_restart.emit((target_restart.clone(), a, s, true)))}
                                            >{icons::replay(20)}</button>
                                        </>
                                    }
                                } else if !crate::models::is_playable(&cur) {
                                    html! { <span class="jf-missing-badge jf-missing-badge-lg">{"Missing"}</span> }
                                } else {
                                    html! {}
                                }
                            }
                            <button
                                class={classes!("jf-action-circle", is_played.then_some("played"))}
                                title="Mark Played"
                                onclick={on_toggle_played}
                            >{icons::check(20)}</button>
                            <button
                                class={classes!("jf-action-circle", is_fav.then_some("fav"))}
                                title="Favorite"
                                onclick={on_toggle_fav}
                            >{icons::favorite(20)}</button>
                            <button
                                class="jf-action-circle"
                                title="More"
                                aria-label="More"
                                onclick={Callback::from({
                                    let more_open = more_open.clone();
                                    let download_token = download_token.clone();
                                    let auth = props.auth.clone();
                                    let on_toast = props.on_toast.clone();
                                    let item_id = cur.id.clone();
                                    let downloadable = is_playable_file;
                                    move |_| {
                                        let opening = !*more_open;
                                        more_open.set(opening);
                                        if !(opening && downloadable) {
                                            return;
                                        }
                                        let download_token = download_token.clone();
                                        let auth = auth.clone();
                                        let on_toast = on_toast.clone();
                                        let item_id = item_id.clone();
                                        spawn_local(async move {
                                            let need = api::TokenNeed::Short;
                                            match api::item_stream_token(&auth, &item_id, need)
                                                .await
                                            {
                                                Ok(t) => download_token.set(Some((item_id, t))),
                                                Err(e) => on_toast
                                                    .emit(format!("Download unavailable: {e}")),
                                            }
                                        });
                                    }
                                })}
                            >{icons::more_vert(20)}</button>

                            {
                                if *more_open {
                                    let dl_url = download_token
                                        .as_ref()
                                        .filter(|(id, _)| is_playable_file && *id == cur.id)
                                        .map(|(_, token)| api::download_url(&cur.id, token));
                                    let is_admin = props.auth.user.policy.is_administrator;
                                    let cur_for_edit = cur.clone();
                                    html! {
                                        <div class="jf-more-menu">
                                            {
                                                if let Some(dl_url) = dl_url {
                                                    html! {
                                                        <a class="jf-menu-item" href={dl_url} download={cur.name.clone()}>
                                                            {icons::download_icon(18)}<span>{"Download"}</span>
                                                        </a>
                                                    }
                                                } else {
                                                    html! {}
                                                }
                                            }
                                            {
                                                if is_admin {
                                                    let modal_del = modal.clone();
                                                    let more_open_del = more_open.clone();
                                                    let keep_files_del = delete_keep_files.clone();
                                                    let more_open_edit = more_open.clone();
                                                    let modal_edit = modal.clone();
                                                    let edit_name = edit_name.clone();
                                                    let edit_overview = edit_overview.clone();
                                                    let edit_year = edit_year.clone();
                                                    let edit_rating = edit_rating.clone();
                                                    let edit_genres = edit_genres.clone();
                                                    let edit_locked = edit_locked.clone();
                                                    let edit_display_order = edit_display_order.clone();
                                                    let edit_ids = edit_ids.clone();
                                                    let edit_orders = edit_orders.clone();
                                                    let auth_edit = props.auth.clone();
                                                    let more_open_img = more_open.clone();
                                                    let modal_img = modal.clone();
                                                    let more_open_identify = more_open.clone();
                                                    let modal_identify = modal.clone();
                                                    let can_identify = matches!(cur.item_type.as_str(), "Series" | "Movie");
                                                    let more_open_ref = more_open.clone();
                                                    let modal_ref = modal.clone();
                                                    html! {
                                                        <>
                                                            <button
                                                                class="jf-menu-item"
                                                                onclick={Callback::from(move |_| {
                                                                    more_open_edit.set(false);
                                                                    edit_name.set(cur_for_edit.name.clone());
                                                                    edit_overview.set(cur_for_edit.overview.clone().unwrap_or_default());
                                                                    edit_year.set(cur_for_edit.production_year.map(|y| y.to_string()).unwrap_or_default());
                                                                    edit_rating.set(cur_for_edit.community_rating.map(|r| format!("{r:.1}")).unwrap_or_default());
                                                                    edit_genres.set(cur_for_edit.genres.join(", "));
                                                                    edit_locked.set(cur_for_edit.lock_data.unwrap_or(false));
                                                                    edit_display_order.set(cur_for_edit.display_order.clone().unwrap_or_default());
                                                                    edit_ids.set(Vec::new());
                                                                    edit_orders.set(Vec::new());
                                                                    modal_edit.set(DetailModal::EditMetadata);
                                                                    // The id fields and episode orders come from the server.
                                                                    let token = auth_edit.token.clone();
                                                                    let item_id = cur_for_edit.id.clone();
                                                                    let current = cur_for_edit.provider_ids.clone();
                                                                    let edit_ids = edit_ids.clone();
                                                                    let edit_orders = edit_orders.clone();
                                                                    spawn_local(async move {
                                                                        let url = format!("/Items/{item_id}/MetadataEditor");
                                                                        if let Ok(info) = api::get_json::<crate::models::MetadataEditorInfo>(&url, Some(&token)).await {
                                                                            edit_ids.set(crate::models::provider_id_rows(&info, &current));
                                                                            edit_orders.set(info.display_orders);
                                                                        }
                                                                    });
                                                                })}
                                                            >{icons::edit(18)}<span>{"Edit metadata"}</span></button>
                                                            if can_identify {
                                                                <button
                                                                    class="jf-menu-item"
                                                                    onclick={Callback::from(move |_| {
                                                                        more_open_identify.set(false);
                                                                        modal_identify.set(DetailModal::Identify);
                                                                    })}
                                                                >{icons::search(18)}<span>{"Identify"}</span></button>
                                                            }
                                                            <button
                                                                class="jf-menu-item"
                                                                onclick={Callback::from(move |_| {
                                                                    more_open_img.set(false);
                                                                    modal_img.set(DetailModal::EditImages);
                                                                })}
                                                            >{icons::image_icon(18)}<span>{"Edit images"}</span></button>
                                                            <button
                                                                class="jf-menu-item"
                                                                onclick={Callback::from(move |_| {
                                                                    more_open_ref.set(false);
                                                                    modal_ref.set(DetailModal::RefreshMetadata);
                                                                })}
                                                            >{icons::refresh(18)}<span>{"Refresh metadata"}</span></button>
                                                            <button
                                                                class="jf-menu-item"
                                                                style="color:#f87171;"
                                                                onclick={Callback::from(move |_| {
                                                                    more_open_del.set(false);
                                                                    keep_files_del.set(false);
                                                                    modal_del.set(DetailModal::ConfirmDelete);
                                                                })}
                                                            >{icons::delete_icon(18)}<span>{"Delete"}</span></button>
                                                        </>
                                                    }
                                                } else {
                                                    html! {}
                                                }
                                            }
                                            <button
                                                class="jf-menu-item"
                                                onclick={Callback::from({
                                                    let more_open = more_open.clone();
                                                    let modal = modal.clone();
                                                    move |_| {
                                                        more_open.set(false);
                                                        modal.set(DetailModal::MediaInfo);
                                                    }
                                                })}
                                            >{icons::info_icon(18)}<span>{"Media Info"}</span></button>
                                        </div>
                                    }
                                } else {
                                    html! {}
                                }
                            }
                        </div>
                    </div>

                    {
                        match *modal {
                            DetailModal::RefreshMetadata => {
                                let auth = props.auth.clone();
                                let id = cur.id.clone();
                                let refresh_mode_cb = refresh_mode.clone();
                                let replace_images_cb = replace_images.clone();
                                let refreshing_cb = refreshing.clone();
                                let reload_tick_cb = reload_tick.clone();
                                let img_bust_cb = img_bust.clone();
                                let modal_cb = modal.clone();
                                let modal_close = modal.clone();
                                let on_toast = props.on_toast.clone();
                                let cur_mode = (*refresh_mode).clone();
                                let cur_rep = *replace_images;
                                let is_busy = *refreshing;
                                html! {
                                    <div class="jf-modal-backdrop">
                                        <div class="jf-modal">
                                            <div class="jf-modal-head">
                                                <span>{"Refresh Metadata"}</span>
                                                <button onclick={Callback::from(move |_| modal_close.set(DetailModal::None))}>{"✕"}</button>
                                            </div>
                                            <div class="jf-field">
                                                <label>{"Refresh mode"}</label>
                                                <select
                                                    class="jf-select"
                                                    onchange={Callback::from(move |e: Event| {
                                                        let s: HtmlSelectElement = e.target_unchecked_into();
                                                        refresh_mode_cb.set(s.value());
                                                    })}
                                                >
                                                    <option value="ValidationOnly" selected={cur_mode == "ValidationOnly"}>{"Scan for new and updated files"}</option>
                                                    <option value="Default" selected={cur_mode == "Default"}>{"Search for missing metadata"}</option>
                                                    <option value="FullRefresh" selected={cur_mode == "FullRefresh"}>{"Replace all metadata"}</option>
                                                </select>
                                            </div>
                                            <label class="jf-checkbox-row">
                                                <input
                                                    type="checkbox"
                                                    checked={cur_rep}
                                                    onchange={Callback::from(move |e: Event| {
                                                        let i: HtmlInputElement = e.target_unchecked_into();
                                                        replace_images_cb.set(i.checked());
                                                    })}
                                                />
                                                <span>{"Replace existing images"}</span>
                                            </label>
                                            <div class="jf-modal-actions">
                                                <button
                                                    class="jf-btn-secondary"
                                                    onclick={Callback::from({
                                                        let modal = modal.clone();
                                                        move |_| modal.set(DetailModal::None)
                                                    })}
                                                >{"Cancel"}</button>
                                                <button
                                                    class="jf-btn-primary"
                                                    disabled={is_busy}
                                                    onclick={Callback::from(move |_| {
                                                        refreshing_cb.set(true);
                                                        let auth = auth.clone();
                                                        let id = id.clone();
                                                        let mode = cur_mode.clone();
                                                        let rep_meta = mode == "FullRefresh";
                                                        let rep_img = cur_rep;
                                                        let refreshing_cb = refreshing_cb.clone();
                                                        let reload_tick_cb = reload_tick_cb.clone();
                                                        let img_bust_cb = img_bust_cb.clone();
                                                        let modal_cb = modal_cb.clone();
                                                        let on_toast = on_toast.clone();
                                                        spawn_local(async move {
                                                            let url = format!(
                                                                "/Items/{id}/Refresh?MetadataRefreshMode={mode}&ReplaceAllMetadata={rep_meta}&ReplaceAllImages={rep_img}"
                                                            );
                                                            match api::post_empty(&url, Some(&auth.token), None).await {
                                                                Ok(_) => {
                                                                    img_bust_cb.set(*img_bust_cb + 1);
                                                                    reload_tick_cb.set(*reload_tick_cb + 1);
                                                                    modal_cb.set(DetailModal::None);
                                                                    on_toast.emit("Metadata and visuals refreshed".to_string());
                                                                }
                                                                Err(e) => on_toast.emit(format!("Refresh failed: {e}")),
                                                            }
                                                            refreshing_cb.set(false);
                                                        });
                                                    })}
                                                >{if is_busy { "Refreshing..." } else { "Refresh" }}</button>
                                            </div>
                                        </div>
                                    </div>
                                }
                            }
                            DetailModal::EditMetadata => {
                                let auth = props.auth.clone();
                                let id = cur.id.clone();
                                let modal_close = modal.clone();
                                let modal_save = modal.clone();
                                let reload_tick_cb = reload_tick.clone();
                                let on_toast = props.on_toast.clone();
                                let edit_name_v = (*edit_name).clone();
                                let edit_overview_v = (*edit_overview).clone();
                                let edit_year_v = (*edit_year).clone();
                                let edit_rating_v = (*edit_rating).clone();
                                let edit_genres_v = (*edit_genres).clone();
                                let edit_locked_v = *edit_locked;
                                let edit_locked_cb = edit_locked.clone();
                                let edit_name_cb = edit_name.clone();
                                let edit_overview_cb = edit_overview.clone();
                                let edit_year_cb = edit_year.clone();
                                let edit_rating_cb = edit_rating.clone();
                                let edit_genres_cb = edit_genres.clone();
                                let is_series = cur.item_type == "Series";
                                let order_v = (*edit_display_order).clone();
                                let order_cb = edit_display_order.clone();
                                let orders_v = (*edit_orders).clone();
                                let ids_v = (*edit_ids).clone();
                                let current_ids = cur.provider_ids.clone();
                                let item_type = cur.item_type.clone();
                                html! {
                                    <div class="jf-modal-backdrop">
                                        <div class="jf-modal">
                                            <div class="jf-modal-head">
                                                <span>{"Edit Metadata"}</span>
                                                <button onclick={Callback::from(move |_| modal_close.set(DetailModal::None))}>{"✕"}</button>
                                            </div>
                                            <div class="jf-field">
                                                <label>{"Title"}</label>
                                                <input class="jf-input" value={edit_name_v.clone()} oninput={Callback::from(move |e: InputEvent| {
                                                    let i: HtmlInputElement = e.target_unchecked_into();
                                                    edit_name_cb.set(i.value());
                                                })} />
                                            </div>
                                            <div class="jf-field">
                                                <label>{"Overview"}</label>
                                                <textarea class="jf-textarea" value={edit_overview_v.clone()} oninput={Callback::from(move |e: InputEvent| {
                                                    let i: HtmlTextAreaElement = e.target_unchecked_into();
                                                    edit_overview_cb.set(i.value());
                                                })} />
                                            </div>
                                            <div style="display:grid;grid-template-columns:1fr 1fr;gap:12px;">
                                                <div class="jf-field">
                                                    <label>{"Year"}</label>
                                                    <input class="jf-input" value={edit_year_v.clone()} oninput={Callback::from(move |e: InputEvent| {
                                                        let i: HtmlInputElement = e.target_unchecked_into();
                                                        edit_year_cb.set(i.value());
                                                    })} />
                                                </div>
                                                <div class="jf-field">
                                                    <label>{"Community Rating"}</label>
                                                    <input class="jf-input" value={edit_rating_v.clone()} oninput={Callback::from(move |e: InputEvent| {
                                                        let i: HtmlInputElement = e.target_unchecked_into();
                                                        edit_rating_cb.set(i.value());
                                                    })} />
                                                </div>
                                            </div>
                                            <div class="jf-field">
                                                <label>{"Genres (comma-separated)"}</label>
                                                <input class="jf-input" value={edit_genres_v.clone()} oninput={Callback::from(move |e: InputEvent| {
                                                    let i: HtmlInputElement = e.target_unchecked_into();
                                                    edit_genres_cb.set(i.value());
                                                })} />
                                            </div>
                                            {
                                                if is_series {
                                                    let known = order_v.is_empty() || orders_v.iter().any(|o| o.id == order_v);
                                                    html! {
                                                        <div class="jf-field">
                                                            <label for="jf-edit-display-order">{"Episode order"}</label>
                                                            <select id="jf-edit-display-order" class="jf-select" onchange={Callback::from(move |e: Event| {
                                                                let s: HtmlSelectElement = e.target_unchecked_into();
                                                                order_cb.set(s.value());
                                                            })}>
                                                                <option value="" selected={order_v.is_empty()}>{"Default"}</option>
                                                                { for orders_v.iter().map(|o| html! {
                                                                    <option value={o.id.clone()} selected={o.id == order_v}>
                                                                        { format!("{} ({})", o.name, o.provider) }
                                                                    </option>
                                                                }) }
                                                                {
                                                                    if known {
                                                                        html! {}
                                                                    } else {
                                                                        html! { <option value={order_v.clone()} selected=true>{order_v.clone()}</option> }
                                                                    }
                                                                }
                                                            </select>
                                                        </div>
                                                    }
                                                } else {
                                                    html! {}
                                                }
                                            }
                                            {
                                                if ids_v.is_empty() {
                                                    html! {}
                                                } else {
                                                    html! {
                                                        <div class="jf-edit-ids">
                                                            <div class="jf-edit-ids-title">{"External IDs"}</div>
                                                            {
                                                                for ids_v.iter().enumerate().map(|(n, row)| {
                                                                    let edit_ids = edit_ids.clone();
                                                                    let input_id = format!("jf-edit-id-{}", row.key);
                                                                    html! {
                                                                        <div class="jf-field">
                                                                            <label for={input_id.clone()}>{ format!("{} {} ID", row.name, item_type) }</label>
                                                                            <input id={input_id} class="jf-input" value={row.value.clone()} oninput={Callback::from(move |e: InputEvent| {
                                                                                let i: HtmlInputElement = e.target_unchecked_into();
                                                                                let mut rows = (*edit_ids).clone();
                                                                                if let Some(r) = rows.get_mut(n) {
                                                                                    r.value = i.value();
                                                                                }
                                                                                edit_ids.set(rows);
                                                                            })} />
                                                                        </div>
                                                                    }
                                                                })
                                                            }
                                                        </div>
                                                    }
                                                }
                                            }
                                            <label class="jf-field" style="display:flex;align-items:center;gap:8px;cursor:pointer;">
                                                <input type="checkbox" checked={edit_locked_v} onchange={Callback::from(move |e: Event| {
                                                    let i: HtmlInputElement = e.target_unchecked_into();
                                                    edit_locked_cb.set(i.checked());
                                                })} />
                                                <span>{"Lock this item (rescans and refreshes keep its metadata and artwork)"}</span>
                                            </label>
                                            <div class="jf-modal-actions">
                                                <button class="jf-btn-secondary" onclick={Callback::from({
                                                    let modal = modal.clone();
                                                    move |_| modal.set(DetailModal::None)
                                                })}>{"Cancel"}</button>
                                                <button class="jf-btn-primary" onclick={Callback::from(move |_| {
                                                    let auth = auth.clone();
                                                    let id = id.clone();
                                                    let mut body = edit_metadata_body(
                                                        &edit_name_v,
                                                        &edit_overview_v,
                                                        &edit_year_v,
                                                        &edit_rating_v,
                                                        &edit_genres_v,
                                                        edit_locked_v,
                                                    );
                                                    if is_series {
                                                        body["DisplayOrder"] = json!(order_v);
                                                    }
                                                    // Only once the editor's id fields have loaded.
                                                    if !ids_v.is_empty() {
                                                        body["ProviderIds"] = json!(crate::models::provider_ids_payload(&current_ids, &ids_v));
                                                    }
                                                    let modal_save = modal_save.clone();
                                                    let reload_tick_cb = reload_tick_cb.clone();
                                                    let on_toast = on_toast.clone();
                                                    spawn_local(async move {
                                                        match api::post_empty(&format!("/Items/{id}"), Some(&auth.token), Some(&body)).await {
                                                            Ok(_) => {
                                                                reload_tick_cb.set(*reload_tick_cb + 1);
                                                                modal_save.set(DetailModal::None);
                                                                on_toast.emit("Metadata saved".to_string());
                                                            }
                                                            Err(e) => on_toast.emit(format!("Save failed: {e}")),
                                                        }
                                                    });
                                                })}>{"Save"}</button>
                                            </div>
                                        </div>
                                    </div>
                                }
                            }
                            DetailModal::EditImages => {
                                let auth = props.auth.clone();
                                let auth_del = props.auth.clone();
                                let id = cur.id.clone();
                                let id_del = cur.id.clone();
                                let modal_close = modal.clone();
                                let img_url_v = (*img_url_input).clone();
                                let img_type_v = (*img_type_select).clone();
                                let img_type_del = (*img_type_select).clone();
                                let img_url_cb = img_url_input.clone();
                                let img_type_cb = img_type_select.clone();
                                let img_bust_save = img_bust.clone();
                                let img_bust_del = img_bust.clone();
                                let on_toast_save = props.on_toast.clone();
                                let on_toast_del = props.on_toast.clone();
                                html! {
                                    <div class="jf-modal-backdrop">
                                        <div class="jf-modal">
                                            <div class="jf-modal-head">
                                                <span>{"Edit Images"}</span>
                                                <button onclick={Callback::from(move |_| modal_close.set(DetailModal::None))}>{"✕"}</button>
                                            </div>
                                            <div class="jf-field">
                                                <label>{"Image Type"}</label>
                                                <select class="jf-select" onchange={Callback::from(move |e: Event| {
                                                    let s: HtmlSelectElement = e.target_unchecked_into();
                                                    img_type_cb.set(s.value());
                                                })}>
                                                    <option value="Primary" selected={img_type_v == "Primary"}>{"Primary"}</option>
                                                    <option value="Backdrop" selected={img_type_v == "Backdrop"}>{"Backdrop"}</option>
                                                </select>
                                            </div>
                                            <div class="jf-field">
                                                <button type="button" class="jf-btn-secondary" onclick={{
                                                    let modal = modal.clone();
                                                    Callback::from(move |_| modal.set(DetailModal::ImagePicker))
                                                }}>{icons::search(16)}{" Search providers for images"}</button>
                                            </div>
                                            <div class="jf-field">
                                                <label>{"Set Image from URL"}</label>
                                                <input
                                                    class="jf-input"
                                                    placeholder="https://example.com/poster.jpg"
                                                    value={img_url_v.clone()}
                                                    oninput={Callback::from(move |e: InputEvent| {
                                                        let i: HtmlInputElement = e.target_unchecked_into();
                                                        img_url_cb.set(i.value());
                                                    })}
                                                />
                                            </div>
                                            <div class="jf-modal-actions">
                                                <button class="jf-btn-secondary" onclick={Callback::from(move |_| {
                                                    let auth = auth_del.clone();
                                                    let id = id_del.clone();
                                                    let kind = img_type_del.clone();
                                                    let img_bust_del = img_bust_del.clone();
                                                    let on_toast = on_toast_del.clone();
                                                    spawn_local(async move {
                                                        match api::delete_empty(&format!("/Items/{id}/Images/{kind}"), Some(&auth.token)).await {
                                                            Ok(_) => {
                                                                img_bust_del.set(*img_bust_del + 1);
                                                                on_toast.emit(format!("Reset {kind} image"));
                                                            }
                                                            Err(e) => on_toast.emit(format!("Reset failed: {e}")),
                                                        }
                                                    });
                                                })}>{"Reset / Regenerate"}</button>
                                                <button class="jf-btn-primary" onclick={Callback::from(move |_| {
                                                    let auth = auth.clone();
                                                    let id = id.clone();
                                                    let kind = img_type_v.clone();
                                                    let url_val = img_url_v.clone();
                                                    let img_bust_save = img_bust_save.clone();
                                                    let on_toast = on_toast_save.clone();
                                                    spawn_local(async move {
                                                        match api::post_empty(
                                                            &format!("/Items/{id}/Images/{kind}/Url"),
                                                            Some(&auth.token),
                                                            Some(&json!({ "Url": url_val })),
                                                        ).await {
                                                            Ok(_) => {
                                                                img_bust_save.set(*img_bust_save + 1);
                                                                on_toast.emit(format!("Updated {kind} image"));
                                                            }
                                                            Err(e) => on_toast.emit(format!("Image update failed: {e}")),
                                                        }
                                                    });
                                                })}>{"Apply Image"}</button>
                                            </div>
                                        </div>
                                    </div>
                                }
                            }
                            DetailModal::ConfirmDelete => {
                                let auth = props.auth.clone();
                                let id = cur.id.clone();
                                let on_toast = props.on_toast.clone();
                                let modal_close = modal.clone();
                                let modal_cancel = modal.clone();
                                let modal_done = modal.clone();
                                let keep_files = *delete_keep_files;
                                let keep_files_cb = delete_keep_files.clone();
                                html! {
                                    <div class="jf-modal-backdrop">
                                        <div class="jf-modal">
                                            <div class="jf-modal-head">
                                                <span>{delete_button_label(keep_files)}</span>
                                                <button onclick={Callback::from(move |_| modal_close.set(DetailModal::None))}>{"✕"}</button>
                                            </div>
                                            <p>{delete_confirmation_text(&cur.name, keep_files)}</p>
                                            <label class="jf-field" style="display:flex;align-items:center;gap:8px;cursor:pointer;">
                                                <input type="checkbox" checked={keep_files} onchange={Callback::from(move |e: Event| {
                                                    let i: HtmlInputElement = e.target_unchecked_into();
                                                    keep_files_cb.set(i.checked());
                                                })} />
                                                <span>{"Keep the files on disk"}</span>
                                            </label>
                                            <div class="jf-modal-actions">
                                                <button class="jf-btn-secondary" onclick={Callback::from(move |_| modal_cancel.set(DetailModal::None))}>{"Cancel"}</button>
                                                <button class="jf-btn-danger" onclick={Callback::from(move |_| {
                                                    let auth = auth.clone();
                                                    let id = id.clone();
                                                    let on_toast = on_toast.clone();
                                                    let modal_done = modal_done.clone();
                                                    spawn_local(async move {
                                                        match api::delete_empty(&delete_item_url(&id, keep_files), Some(&auth.token)).await {
                                                            Ok(_) => {
                                                                modal_done.set(DetailModal::None);
                                                                on_toast.emit(if keep_files { "Removed from the library" } else { "Item deleted" }.to_string());
                                                                router::navigate_back();
                                                            }
                                                            Err(e) => {
                                                                modal_done.set(DetailModal::None);
                                                                on_toast.emit(format!("Delete failed: {e}"));
                                                            }
                                                        }
                                                    });
                                                })}>{delete_button_label(keep_files)}</button>
                                            </div>
                                        </div>
                                    </div>
                                }
                            }
                            DetailModal::Identify => {
                                let close = modal.clone();
                                let applied = (modal.clone(), reload_tick.clone(), img_bust.clone());
                                html! {
                                    <crate::identify::IdentifyDialog
                                        auth={props.auth.clone()}
                                        item_id={cur.id.clone()}
                                        item_type={cur.item_type.clone()}
                                        name={cur.name.clone()}
                                        year={cur.production_year}
                                        provider_ids={cur.provider_ids.clone()}
                                        on_close={Callback::from(move |_| close.set(DetailModal::None))}
                                        on_applied={Callback::from(move |_| {
                                            let (modal, reload_tick, img_bust) = &applied;
                                            img_bust.set(**img_bust + 1);
                                            reload_tick.set(**reload_tick + 1);
                                            modal.set(DetailModal::None);
                                        })}
                                        on_toast={props.on_toast.clone()}
                                    />
                                }
                            }
                            DetailModal::ImagePicker => {
                                let close = modal.clone();
                                let done = (modal.clone(), reload_tick.clone(), img_bust.clone());
                                html! {
                                    <crate::image_picker::RemoteImagePicker
                                        auth={props.auth.clone()}
                                        item_id={cur.id.clone()}
                                        image_type={(*img_type_select).clone()}
                                        on_close={Callback::from(move |_| close.set(DetailModal::EditImages))}
                                        on_downloaded={Callback::from(move |_| {
                                            let (modal, reload_tick, img_bust) = &done;
                                            img_bust.set(**img_bust + 1);
                                            reload_tick.set(**reload_tick + 1);
                                            modal.set(DetailModal::None);
                                        })}
                                        on_toast={props.on_toast.clone()}
                                    />
                                }
                            }
                            DetailModal::MediaInfo => {
                                let modal_close = modal.clone();
                                html! {
                                    <div class="jf-modal-backdrop">
                                        <div class="jf-modal">
                                            <div class="jf-modal-head">
                                                <span>{"Media Info"}</span>
                                                <button onclick={Callback::from(move |_| modal_close.set(DetailModal::None))}>{"✕"}</button>
                                            </div>
                                            <div style="font-size:13px;display:flex;flex-direction:column;gap:8px;">
                                                <div><strong>{"Container: "}</strong>{cur.container.clone().unwrap_or_else(|| "N/A".into())}</div>
                                                <div><strong>{"Type: "}</strong>{&cur.item_type}</div>
                                                <div><strong>{"Streams: "}</strong>{cur.media_streams.len()}</div>
                                                {
                                                    for cur.media_streams.iter().take(12).map(|s| html! {
                                                        <div style="color:#c8c8c8;padding-left:8px;">
                                                            {format!("#{} [{}] {}", s.index, s.stream_type, s.label())}
                                                        </div>
                                                    })
                                                }
                                            </div>
                                        </div>
                                    </div>
                                }
                            }
                            DetailModal::None => html! {},
                        }
                    }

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
                        if !cur.studios.is_empty() || !genres_to_show.is_empty() {
                            html! {
                                <div class="jf-meta-table">
                                    {
                                        if !cur.studios.is_empty() {
                                            html! {
                                                <>
                                                    <div class="jf-stream-label">{"Studio"}</div>
                                                    <div>{cur.studios.join(", ")}</div>
                                                </>
                                            }
                                        } else {
                                            html! {}
                                        }
                                    }
                                    {
                                        if !genres_to_show.is_empty() {
                                            html! {
                                                <>
                                                    <div class="jf-stream-label">{"Genres"}</div>
                                                    <div>{genres_to_show.join(", ")}</div>
                                                </>
                                            }
                                        } else {
                                            html! {}
                                        }
                                    }
                                    { render_links(&cur.external_urls) }
                                </div>
                            }
                        } else if !cur.external_urls.is_empty() {
                            html! { <div class="jf-meta-table">{ render_links(&cur.external_urls) }</div> }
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
                                                let img = api::item_image_url_sized(
                                                    s, "Primary", image_token, Some(300), None,
                                                );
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
                                                let id_info = ep.id.clone();
                                                let id_more = ep.id.clone();
                                                let id_played = ep.id.clone();
                                                let id_fav = ep.id.clone();
                                                let play_id = ep.id.clone();
                                                let img = api::item_image_url_sized(
                                                    ep, "Primary", image_token, Some(400), None,
                                                );
                                                let on_navigate = props.on_navigate.clone();
                                                let on_nav_info = props.on_navigate.clone();
                                                let on_nav_more = props.on_navigate.clone();
                                                let on_play = props.on_play.clone();
                                                let ep_played = ep.user_data.as_ref().map(|u| u.played).unwrap_or(false);
                                                let ep_fav = ep.user_data.as_ref().map(|u| u.is_favorite).unwrap_or(false);
                                                let ep_pct = ep.progress_pct();
                                                let auth_played = props.auth.clone();
                                                let auth_fav = props.auth.clone();
                                                let reload_played = reload_tick.clone();
                                                let reload_fav = reload_tick.clone();
                                                let label = match ep.index_number {
                                                    Some(n) => format!("{n}. {}", ep.name),
                                                    None => ep.name.clone(),
                                                };
                                                let ep_ends = format_item_ends_at(ep.run_time_ticks);
                                                let ep_playable = crate::models::is_playable(ep);
                                                html! {
                                                    <div
                                                        class={classes!("jf-episode-row", (!ep_playable).then_some("jf-episode-missing"))}
                                                        onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
                                                    >
                                                        <div class="jf-episode-thumb">
                                                            <img src={img} alt={ep.name.clone()} loading="lazy" />
                                                            {
                                                                if ep_playable {
                                                                    html! {
                                                                        <div class="jf-card-hover-overlay">
                                                                            <button
                                                                                class="jf-overlay-play-btn"
                                                                                title="Play Episode"
                                                                                onclick={Callback::from(move |e: MouseEvent| {
                                                                                    e.stop_propagation();
                                                                                    on_play.emit((play_id.clone(), None, None, false));
                                                                                })}
                                                                            >{icons::play_arrow(24)}</button>
                                                                        </div>
                                                                    }
                                                                } else {
                                                                    html! {}
                                                                }
                                                            }
                                                            { if ep_played { html! { <span class="jf-badge">{icons::check(14)}</span> } } else { html! {} } }
                                                            {
                                                                if ep_pct > 0.5 {
                                                                    html! {
                                                                        <div class="jf-progress-track">
                                                                            <div class="jf-progress-fill" style={format!("width:{ep_pct:.1}%")} />
                                                                        </div>
                                                                    }
                                                                } else {
                                                                    html! {}
                                                                }
                                                            }
                                                        </div>
                                                        <div class="jf-episode-info">
                                                            <div class="jf-episode-name">
                                                                {label}
                                                                { if ep_playable { html! {} } else { html! { <span class="jf-missing-badge">{"Missing"}</span> } } }
                                                            </div>
                                                            <div class="jf-episode-meta">
                                                                { if let Some(rt) = ep.runtime_minutes_label() { html! { <span>{rt}</span> } } else { html! {} } }
                                                                {
                                                                    if let Some(cr) = ep.community_rating {
                                                                        html! {
                                                                            <span class="jf-star-rating">
                                                                                {icons::star(13)}
                                                                                <span>{format!("{cr:.1}")}</span>
                                                                            </span>
                                                                        }
                                                                    } else {
                                                                        html! {}
                                                                    }
                                                                }
                                                                { if let Some(ea) = ep_ends { html! { <span>{ea}</span> } } else { html! {} } }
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
                                                                class="jf-ep-icon-btn"
                                                                title="Episode Details"
                                                                onclick={Callback::from(move |e: MouseEvent| {
                                                                    e.stop_propagation();
                                                                    on_nav_info.emit(Route::ItemDetail(id_info.clone()));
                                                                })}
                                                            >{icons::info_icon(19)}</button>
                                                            if ep_playable {
                                                            <button
                                                                class={classes!("jf-ep-icon-btn", ep_played.then_some("played"))}
                                                                title="Mark Played"
                                                                onclick={Callback::from(move |e: MouseEvent| {
                                                                    e.stop_propagation();
                                                                    let auth = auth_played.clone();
                                                                    let ep_id = id_played.clone();
                                                                    let reload = reload_played.clone();
                                                                    spawn_local(async move {
                                                                        let _ = api::toggle_played(&auth, &ep_id, ep_played).await;
                                                                        reload.set(*reload + 1);
                                                                    });
                                                                })}
                                                            >{icons::check(19)}</button>
                                                            <button
                                                                class={classes!("jf-ep-icon-btn", ep_fav.then_some("fav"))}
                                                                title="Favorite"
                                                                onclick={Callback::from(move |e: MouseEvent| {
                                                                    e.stop_propagation();
                                                                    let auth = auth_fav.clone();
                                                                    let ep_id = id_fav.clone();
                                                                    let reload = reload_fav.clone();
                                                                    spawn_local(async move {
                                                                        let _ = api::toggle_favorite(&auth, &ep_id, ep_fav).await;
                                                                        reload.set(*reload + 1);
                                                                    });
                                                                })}
                                                            >{icons::favorite(19)}</button>
                                                            <button
                                                                class="jf-ep-icon-btn"
                                                                title="More"
                                                                onclick={Callback::from(move |e: MouseEvent| {
                                                                    e.stop_propagation();
                                                                    on_nav_more.emit(Route::ItemDetail(id_more.clone()));
                                                                })}
                                                            >{icons::more_vert(19)}</button>
                                                            }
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

            {
                if !more_from_season.is_empty() || !people_to_show.is_empty() || !similar.is_empty() {
                    let more_left = season_more_ref.clone();
                    let more_right = season_more_ref.clone();
                    let cast_left = cast_row_ref.clone();
                    let cast_right = cast_row_ref.clone();
                    let sim_left = similar_row_ref.clone();
                    let sim_right = similar_row_ref.clone();
                    let season_title = cur
                        .parent_index_number
                        .map(|n| format!("More from Season {n}"))
                        .unwrap_or_else(|| "More from Season".to_string());
                    html! {
                        <div class="jf-detail-secondary">
                            {
                                if !more_from_season.is_empty() {
                                    html! {
                                        <section class="jf-section">
                                            <div class="jf-section-head">
                                                <h2 class="jf-section-title">{season_title}</h2>
                                                <div class="jf-scroll-arrows">
                                                    <button class="jf-scroll-btn" title="Scroll Left" onclick={Callback::from(move |_| scroll_row(&more_left, -600.0))}>{icons::chevron_left(20)}</button>
                                                    <button class="jf-scroll-btn" title="Scroll Right" onclick={Callback::from(move |_| scroll_row(&more_right, 600.0))}>{icons::chevron_right(20)}</button>
                                                </div>
                                            </div>
                                            <div ref={season_more_ref} class="jf-row">
                                                {
                                                    for more_from_season.iter().map(|ep| {
                                                        let id = ep.id.clone();
                                                        let play_id = ep.id.clone();
                                                        let img = api::item_image_url_sized(
                                                            ep,
                                                            "Primary",
                                                            image_token,
                                                            Some(400),
                                                            None,
                                                        );
                                                        let pct = ep.progress_pct();
                                                        let played = ep.user_data.as_ref().map(|u| u.played).unwrap_or(false);
                                                        let on_navigate = props.on_navigate.clone();
                                                        let on_play = props.on_play.clone();
                                                        let caption = match ep.index_number {
                                                            Some(n) => format!("{n}. {}", ep.name),
                                                            None => ep.name.clone(),
                                                        };
                                                        let ep_playable = crate::models::is_playable(ep);
                                                        html! {
                                                            <div
                                                                class={classes!("jf-landscape-card", (!ep_playable).then_some("jf-episode-missing"))}
                                                                onclick={Callback::from(move |_| on_navigate.emit(Route::ItemDetail(id.clone())))}
                                                            >
                                                                <div class="jf-thumb-box">
                                                                    <img src={img} alt={ep.name.clone()} loading="lazy" />
                                                                    if ep_playable {
                                                                    <div class="jf-card-hover-overlay">
                                                                        <button
                                                                            class="jf-overlay-play-btn"
                                                                            title="Play"
                                                                            onclick={Callback::from(move |e: MouseEvent| {
                                                                                e.stop_propagation();
                                                                                on_play.emit((play_id.clone(), None, None, false));
                                                                            })}
                                                                        >{icons::play_arrow(26)}</button>
                                                                    </div>
                                                                    }
                                                                    { if played { html! { <span class="jf-badge">{icons::check(14)}</span> } } else { html! {} } }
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
                                                                <div class="jf-card-caption">{caption}</div>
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
                                if !people_to_show.is_empty() {
                                    html! {
                                        <section class="jf-section">
                                            <div class="jf-section-head">
                                                <h2 class="jf-section-title">{"Cast & Crew"}</h2>
                                                <div class="jf-scroll-arrows">
                                                    <button class="jf-scroll-btn" title="Scroll Left" onclick={Callback::from(move |_| scroll_row(&cast_left, -600.0))}>{icons::chevron_left(20)}</button>
                                                    <button class="jf-scroll-btn" title="Scroll Right" onclick={Callback::from(move |_| scroll_row(&cast_right, 600.0))}>{icons::chevron_right(20)}</button>
                                                </div>
                                            </div>
                                            <div ref={cast_row_ref} class="jf-row">
                                                {
                                                    for people_to_show.iter().enumerate().map(|(idx, p)| {
                                                        let bg_cls = format!("jf-cast-photo jf-card-bg-{}", idx % 5);
                                                        let role_txt = p
                                                            .role
                                                            .as_ref()
                                                            .filter(|r| !r.is_empty())
                                                            .map(|r| format!("as {r}"))
                                                            .unwrap_or_else(|| p.person_type.clone());
                                                        let person_name = p.name.clone();
                                                        let on_person = props.on_navigate.clone();
                                                        // The person's stored photo, else the cast list's portrait.
                                                        let photo = match (&p.id, &p.primary_image_tag) {
                                                            (Some(id), Some(tag)) => Some(api::image_url_sized(
                                                                id,
                                                                "Primary",
                                                                image_token,
                                                                Some(tag),
                                                                Some(240),
                                                                None,
                                                            )),
                                                            _ => p.image_url.is_some().then(|| person_image(idx)),
                                                        };
                                                        html! {
                                                            <button
                                                                type="button"
                                                                class="jf-cast-card"
                                                                title={format!("{}: open their page", p.name)}
                                                                onclick={Callback::from(move |_| on_person.emit(Route::Person(person_name.clone())))}
                                                            >
                                                                <div class={bg_cls}>
                                                                    {
                                                                        match photo {
                                                                            Some(src) => html! { <img src={src} alt={p.name.clone()} loading="lazy" /> },
                                                                            None => icons::person(52),
                                                                        }
                                                                    }
                                                                </div>
                                                                <div class="jf-card-caption">{&p.name}</div>
                                                                <div class="jf-card-sub">{role_txt}</div>
                                                            </button>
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
                                if !similar.is_empty() {
                                    html! {
                                        <section class="jf-section">
                                            <div class="jf-section-head">
                                                <h2 class="jf-section-title">{"More Like This"}</h2>
                                                <div class="jf-scroll-arrows">
                                                    <button class="jf-scroll-btn" title="Scroll Left" onclick={Callback::from(move |_| scroll_row(&sim_left, -600.0))}>{icons::chevron_left(20)}</button>
                                                    <button class="jf-scroll-btn" title="Scroll Right" onclick={Callback::from(move |_| scroll_row(&sim_right, 600.0))}>{icons::chevron_right(20)}</button>
                                                </div>
                                            </div>
                                            <div ref={similar_row_ref} class="jf-row">
                                                {
                                                    for similar.iter().map(|s| render_shelf_poster_card(
                                                        s,
                                                        image_token,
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
                        </div>
                    }
                } else {
                    html! {}
                }
            }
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
    let image_token = props.auth.image_token.as_deref();
    let term = use_state(String::new);
    let results = use_state(Vec::<BaseItemDto>::new);
    let loading = use_state(|| false);
    let search_seq = use_mut_ref(|| 0u64);

    let on_input = {
        let term = term.clone();
        let results = results.clone();
        let loading = loading.clone();
        let search_seq = search_seq.clone();
        let auth = props.auth.clone();
        Callback::from(move |e: InputEvent| {
            let input: HtmlInputElement = e.target_unchecked_into();
            let val = input.value();
            term.set(val.clone());
            let my_seq = {
                let mut s = search_seq.borrow_mut();
                *s += 1;
                *s
            };
            if val.trim().is_empty() {
                results.set(Vec::new());
                loading.set(false);
                return;
            }
            loading.set(true);
            let results = results.clone();
            let loading = loading.clone();
            let search_seq = search_seq.clone();
            let auth = auth.clone();
            spawn_local(async move {
                let enc: String = js_sys::encode_uri_component(val.trim()).into();
                let res =
                    api::fetch_items(&auth, &format!("Recursive=true&SearchTerm={enc}&Limit=30"))
                        .await;
                if *search_seq.borrow() == my_seq {
                    if let Ok(r) = res {
                        results.set(r.items);
                    }
                    loading.set(false);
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
            {
                if *loading {
                    icons::page_spinner("Searching")
                } else {
                    html! {}
                }
            }
            <div class="jf-poster-grid">
                {
                    for results.iter().map(|item| {
                        let id = item.id.clone();
                        let img = api::item_image_url_sized(
                            item, "Primary", image_token, Some(300), None,
                        );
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
    let loading = use_state(|| true);

    {
        let auth = props.auth.clone();
        let channels = channels.clone();
        let loading = loading.clone();
        use_effect_with(*reload, move |_| {
            loading.set(true);
            spawn_local(async move {
                if let Ok(res) = api::get_json::<QueryResult<LiveTvChannelDto>>(
                    "/LiveTv/Channels",
                    Some(&auth.token),
                )
                .await
                {
                    channels.set(res.items);
                }
                loading.set(false);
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

    if *loading {
        return html! {
            <main class="jf-main">
                {icons::page_spinner("Loading Live TV")}
            </main>
        };
    }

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
    let loading = use_state(|| true);

    {
        let auth = props.auth.clone();
        let groups = groups.clone();
        let loading = loading.clone();
        use_effect_with(*reload, move |_| {
            loading.set(true);
            spawn_local(async move {
                if let Ok(list) =
                    api::get_json::<Vec<SyncPlayGroupDto>>("/SyncPlay/List", Some(&auth.token))
                        .await
                {
                    groups.set(list);
                }
                loading.set(false);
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

    if *loading {
        return html! {
            <main class="jf-main">
                {icons::page_spinner("Loading SyncPlay")}
            </main>
        };
    }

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
                                                <td>{g.participant_total()}</td>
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

/// The "Links" row of a detail page: each link opens the other site in a new tab.
pub(crate) fn render_links(links: &[crate::models::ExternalUrlDto]) -> Html {
    let safe: Vec<&crate::models::ExternalUrlDto> = links
        .iter()
        .filter(|l| l.url.starts_with("https://") || l.url.starts_with("http://"))
        .collect();
    if safe.is_empty() {
        return html! {};
    }
    html! {
        <>
            <div class="jf-stream-label">{"Links"}</div>
            <div class="jf-detail-links">
                {
                    for safe.iter().map(|l| html! {
                        <a class="jf-detail-link" href={l.url.clone()} target="_blank" rel="noopener noreferrer">{&l.name}</a>
                    })
                }
            </div>
        </>
    }
}

/// The question the web UI asks before deleting an item: with its files, or, keeping them, out
/// of the library only.
fn delete_confirmation_text(name: &str, keep_files: bool) -> String {
    if keep_files {
        format!(
            "Remove \"{name}\" from the library? Its files stay on disk, and a library scan adds them back while they are in a library folder."
        )
    } else {
        format!("Delete \"{name}\"? This removes its files from disk and cannot be undone.")
    }
}

/// `DELETE /Items/{id}`, with `keepFiles=true` to leave the files on disk.
fn delete_item_url(id: &str, keep_files: bool) -> String {
    if keep_files {
        format!("/Items/{id}?keepFiles=true")
    } else {
        format!("/Items/{id}")
    }
}

/// The delete dialog's title and button.
fn delete_button_label(keep_files: bool) -> &'static str {
    if keep_files { "Remove" } else { "Delete" }
}

/// The body the metadata editor posts to `/Items/{id}`.
fn edit_metadata_body(
    name: &str,
    overview: &str,
    year: &str,
    rating: &str,
    genres: &str,
    locked: bool,
) -> serde_json::Value {
    let genres: Vec<String> = genres
        .split(',')
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty())
        .collect();
    json!({
        "Name": name,
        "Overview": overview,
        "ProductionYear": year.parse::<i32>().ok(),
        "CommunityRating": rating.parse::<f64>().ok(),
        "Genres": genres,
        "LockData": locked
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_confirmation_names_the_item() {
        assert_eq!(
            delete_confirmation_text("Alpha", false),
            "Delete \"Alpha\"? This removes its files from disk and cannot be undone."
        );
    }

    #[test]
    fn keeping_the_files_removes_the_item_from_the_library_only() {
        assert_eq!(
            delete_confirmation_text("Alpha", true),
            "Remove \"Alpha\" from the library? Its files stay on disk, and a library scan adds them back while they are in a library folder."
        );
        assert_eq!(delete_item_url("abc", false), "/Items/abc");
        assert_eq!(delete_item_url("abc", true), "/Items/abc?keepFiles=true");
        assert_eq!(delete_button_label(false), "Delete");
        assert_eq!(delete_button_label(true), "Remove");
    }

    #[test]
    fn edit_metadata_body_includes_lock_data() {
        let body = edit_metadata_body("Alpha", "Plot", "2001", "7.5", "Drama, , Sci-Fi ", true);
        assert_eq!(
            body,
            json!({
                "Name": "Alpha",
                "Overview": "Plot",
                "ProductionYear": 2001,
                "CommunityRating": 7.5,
                "Genres": ["Drama", "Sci-Fi"],
                "LockData": true
            })
        );
        let body = edit_metadata_body("Beta", "", "", "", "", false);
        assert_eq!(body["ProductionYear"], serde_json::Value::Null);
        assert_eq!(body["CommunityRating"], serde_json::Value::Null);
        assert_eq!(body["Genres"], json!([]));
        assert_eq!(body["LockData"], json!(false));
    }
}
