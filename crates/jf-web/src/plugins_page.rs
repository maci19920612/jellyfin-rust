//! Dashboard → Plugins: installed plugins, enabling and disabling them, and their settings
//! form, drawn from the settings each plugin declares in its manifest.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlInputElement, HtmlSelectElement, HtmlTextAreaElement};
use yew::prelude::*;

use crate::api;
use crate::icons;
use crate::models::{PluginInfo, PluginManifestView, PluginSettingField, SessionAuth};

/// What the admin is editing in one settings field.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Text(String),
    /// The stored value never reaches the browser: `is_set` says whether there is one.
    Secret { is_set: bool, new_value: String, cleared: bool },
    Number(String),
    Bool(bool),
    Select(String),
    Multi(Vec<String>),
    /// One entry per line.
    List(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldState {
    pub key: String,
    pub value: FieldValue,
}

fn as_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// The form's starting state from the masked settings the server returns.
pub fn settings_form_state(fields: &[PluginSettingField], masked: &Value) -> Vec<FieldState> {
    fields
        .iter()
        .map(|f| {
            let v = masked.get(&f.key);
            let value = match f.field_type.as_str() {
                "secret" => FieldValue::Secret {
                    is_set: masked.get(format!("{}__set", f.key)).and_then(Value::as_bool).unwrap_or(false),
                    new_value: String::new(),
                    cleared: false,
                },
                "number" => FieldValue::Number(as_string(v)),
                "boolean" => FieldValue::Bool(v.and_then(Value::as_bool).unwrap_or(false)),
                "select" => FieldValue::Select(as_string(v)),
                "multiselect" => FieldValue::Multi(
                    v.and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
                        .unwrap_or_default(),
                ),
                "list" => FieldValue::List(
                    v.and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"))
                        .unwrap_or_default(),
                ),
                _ => FieldValue::Text(as_string(v)),
            };
            FieldState { key: f.key.clone(), value }
        })
        .collect()
}

/// The JSON to save. An untouched secret is `null` (the server keeps it), a cleared one `""`.
pub fn settings_payload(fields: &[PluginSettingField], states: &[FieldState]) -> Value {
    let mut out = Map::new();
    for (f, s) in fields.iter().zip(states) {
        let v = match &s.value {
            FieldValue::Text(t) => Value::String(t.clone()),
            FieldValue::Secret { cleared: true, .. } => Value::String(String::new()),
            FieldValue::Secret { new_value, .. } if !new_value.is_empty() => {
                Value::String(new_value.clone())
            }
            FieldValue::Secret { .. } => Value::Null,
            FieldValue::Number(t) => match t.trim().parse::<f64>() {
                Ok(n) if f.integer && n.fract() == 0.0 => json!(n as i64),
                Ok(n) => json!(n),
                Err(_) => Value::Null,
            },
            FieldValue::Bool(b) => Value::Bool(*b),
            FieldValue::Select(v) if v.is_empty() => Value::Null,
            FieldValue::Select(v) => Value::String(v.clone()),
            FieldValue::Multi(vs) => json!(vs),
            FieldValue::List(text) => json!(
                text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>()
            ),
        };
        out.insert(s.key.clone(), v);
    }
    Value::Object(out)
}

/// Field errors from a `400` answer: `HTTP 400 …: {"Errors": {key: message}}`.
pub fn parse_field_errors(err: &str) -> BTreeMap<String, String> {
    err.find('{')
        .and_then(|i| serde_json::from_str::<Value>(&err[i..]).ok())
        .and_then(|v| v.get("Errors").cloned())
        .and_then(|e| serde_json::from_value(e).ok())
        .unwrap_or_default()
}

/// The status shown on a plugin's card.
pub fn status_label(p: &PluginInfo) -> &'static str {
    match p.status.as_str() {
        "Disabled" => "Disabled",
        "Malfunctioned" => "Malfunctioned",
        "Deleted" => "Missing",
        "NotSupported" => "Not supported",
        _ if p.ready == Some(false) => "Not configured",
        _ => "Active",
    }
}

fn status_class(label: &str) -> &'static str {
    match label {
        "Active" => "active",
        "Not configured" => "unconfigured",
        "Disabled" | "Missing" => "disabled",
        _ => "malfunctioned",
    }
}

#[derive(Clone, PartialEq)]
struct Editing {
    plugin: PluginInfo,
    fields: Vec<PluginSettingField>,
    states: Vec<FieldState>,
    errors: BTreeMap<String, String>,
    saving: bool,
}

#[derive(Properties, PartialEq)]
pub struct PluginsPageProps {
    pub auth: SessionAuth,
    pub on_toast: Callback<String>,
}

#[function_component(PluginsPage)]
pub fn plugins_page(props: &PluginsPageProps) -> Html {
    let plugins = use_state(Vec::<PluginInfo>::new);
    let loading = use_state(|| true);
    let reload = use_state(|| 0u32);
    let editing = use_state(|| Option::<Editing>::None);
    let confirm_uninstall = use_state(|| Option::<String>::None);

    {
        let auth = props.auth.clone();
        let plugins = plugins.clone();
        let loading = loading.clone();
        let on_toast = props.on_toast.clone();
        use_effect_with(*reload, move |_| {
            spawn_local(async move {
                match api::get_json::<Vec<PluginInfo>>("/Plugins", Some(&auth.token)).await {
                    Ok(list) => plugins.set(list),
                    Err(e) => on_toast.emit(format!("Could not load plugins: {e}")),
                }
                loading.set(false);
            });
            || ()
        });
    }

    let action = {
        let auth = props.auth.clone();
        let reload = reload.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |(id, version, verb): (String, String, &'static str)| {
            let auth = auth.clone();
            let reload = reload.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                let url = format!("/Plugins/{id}/{version}/{verb}");
                match api::post_empty(&url, Some(&auth.token), None).await {
                    Ok(()) => on_toast.emit(format!("Plugin {}", if verb == "Enable" { "enabled" } else { "disabled" })),
                    Err(e) => on_toast.emit(format!("{verb} failed: {e}")),
                }
                reload.set(*reload + 1);
            });
        })
    };

    let open_settings = {
        let auth = props.auth.clone();
        let editing = editing.clone();
        let on_toast = props.on_toast.clone();
        Callback::from(move |p: PluginInfo| {
            let auth = auth.clone();
            let editing = editing.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                let manifest = api::get_json::<PluginManifestView>(
                    &format!("/Plugins/{}/Manifest", p.id),
                    Some(&auth.token),
                )
                .await;
                let config =
                    api::get_json::<Value>(&format!("/Plugins/{}/Configuration", p.id), Some(&auth.token)).await;
                match (manifest, config) {
                    (Ok(m), Ok(c)) => {
                        let fields: Vec<PluginSettingField> = m.settings;
                        let states = settings_form_state(&fields, &c);
                        editing.set(Some(Editing { plugin: p, fields, states, errors: BTreeMap::new(), saving: false }));
                    }
                    (Err(e), _) | (_, Err(e)) => on_toast.emit(format!("Could not load the settings: {e}")),
                }
            });
        })
    };

    if let Some(ed) = (*editing).clone() {
        return render_settings(ed, &editing, &props.auth, &reload, &props.on_toast);
    }

    if *loading {
        return icons::page_spinner("Loading plugins");
    }

    html! {
        <div class="jf-admin-form-wrap">
            <h2 class="jf-settings-section-title">{"Plugins"}</h2>
            <p class="jf-field-help">
                {"Plugins are separate programs installed in the server's plugins folder. Jellyfin's .NET plugins do not work here."}
            </p>
            {
                if plugins.is_empty() {
                    html! { <div class="jf-plugin-empty">{"No plugins are installed."}</div> }
                } else {
                    html! {}
                }
            }
            { for plugins.iter().map(|p| render_card(p, &props.auth, &action, &open_settings, &confirm_uninstall, &reload, &props.on_toast)) }
        </div>
    }
}

fn render_card(
    p: &PluginInfo,
    auth: &SessionAuth,
    action: &Callback<(String, String, &'static str)>,
    open_settings: &Callback<PluginInfo>,
    confirm_uninstall: &UseStateHandle<Option<String>>,
    reload: &UseStateHandle<u32>,
    on_toast: &Callback<String>,
) -> Html {
    let label = status_label(p);
    let disabled = p.status == "Disabled";
    let toggle = {
        let action = action.clone();
        let (id, version) = (p.id.clone(), p.version.clone());
        let verb = if disabled { "Enable" } else { "Disable" };
        Callback::from(move |_| action.emit((id.clone(), version.clone(), verb)))
    };
    let settings = {
        let open_settings = open_settings.clone();
        let p = p.clone();
        Callback::from(move |_| open_settings.emit(p.clone()))
    };
    let confirming = confirm_uninstall.as_deref() == Some(p.id.as_str());
    let ask_uninstall = {
        let confirm_uninstall = confirm_uninstall.clone();
        let id = p.id.clone();
        Callback::from(move |_| confirm_uninstall.set(Some(id.clone())))
    };
    let cancel_uninstall = {
        let confirm_uninstall = confirm_uninstall.clone();
        Callback::from(move |_| confirm_uninstall.set(None))
    };
    let do_uninstall = {
        let auth = auth.clone();
        let id = p.id.clone();
        let reload = reload.clone();
        let confirm_uninstall = confirm_uninstall.clone();
        let on_toast = on_toast.clone();
        Callback::from(move |_| {
            let auth = auth.clone();
            let id = id.clone();
            let reload = reload.clone();
            let confirm_uninstall = confirm_uninstall.clone();
            let on_toast = on_toast.clone();
            spawn_local(async move {
                match api::delete_empty(&format!("/Plugins/{id}"), Some(&auth.token)).await {
                    Ok(()) => on_toast.emit("Plugin uninstalled".into()),
                    Err(e) => on_toast.emit(format!("Uninstall failed: {e}")),
                }
                confirm_uninstall.set(None);
                reload.set(*reload + 1);
            });
        })
    };
    let logo = if p.has_image {
        html! { <img class="jf-plugin-logo" src={format!("/Plugins/{}/Image?api_key={}", p.id, auth.token)} alt="" /> }
    } else {
        html! { <span class="jf-plugin-logo jf-plugin-logo-empty">{icons::settings(22)}</span> }
    };
    let show_problem = matches!(label, "Malfunctioned" | "Not configured" | "Missing" | "Not supported");
    html! {
        <div class="jf-plugin-card">
            <div class="jf-plugin-head">
                {logo}
                <div class="jf-plugin-title">
                    <div class="jf-plugin-name">
                        {&p.name}
                        <span class="jf-plugin-version">{format!("v{}", p.version)}</span>
                    </div>
                    <div class="jf-plugin-meta">
                        { p.author.as_deref().filter(|a| !a.is_empty()).map(|a| html! { <span>{format!("by {a}")}</span> }).unwrap_or_default() }
                        { p.source.as_deref().map(|s| html! { <span>{if s == "bundled" { "Bundled" } else { "Installed" }}</span> }).unwrap_or_default() }
                    </div>
                </div>
                <span class={classes!("jf-plugin-status", status_class(label))}>{label}</span>
            </div>
            { if p.description.is_empty() { html! {} } else { html! { <div class="jf-plugin-desc">{&p.description}</div> } } }
            {
                if show_problem {
                    html! {
                        <div class="jf-plugin-problem">
                            { p.status_message.as_deref().map(|m| html! { <div>{m}</div> }).unwrap_or_default() }
                            {
                                if p.stderr_tail.is_empty() || label != "Malfunctioned" {
                                    html! {}
                                } else {
                                    html! { <pre class="jf-plugin-stderr">{p.stderr_tail.join("\n")}</pre> }
                                }
                            }
                        </div>
                    }
                } else {
                    html! {}
                }
            }
            <div class="jf-plugin-actions">
                <button type="button" class="jf-btn-secondary" onclick={toggle}>{if disabled { "Enable" } else { "Disable" }}</button>
                <button type="button" class="jf-btn-secondary" onclick={settings}>{icons::settings(16)}<span>{"Settings"}</span></button>
                {
                    if !p.can_uninstall {
                        html! {}
                    } else if confirming {
                        html! {
                            <span class="jf-plugin-confirm">
                                <span>{"Uninstall and delete its folder and data?"}</span>
                                <button type="button" class="jf-btn-primary jf-btn-danger" onclick={do_uninstall}>{"Uninstall"}</button>
                                <button type="button" class="jf-btn-secondary" onclick={cancel_uninstall}>{"Cancel"}</button>
                            </span>
                        }
                    } else {
                        html! { <button type="button" class="jf-btn-secondary" onclick={ask_uninstall}>{icons::delete_icon(16)}<span>{"Uninstall"}</span></button> }
                    }
                }
            </div>
        </div>
    }
}

fn render_settings(
    ed: Editing,
    editing: &UseStateHandle<Option<Editing>>,
    auth: &SessionAuth,
    reload: &UseStateHandle<u32>,
    on_toast: &Callback<String>,
) -> Html {
    let set_value = {
        let editing = editing.clone();
        Callback::from(move |(index, value): (usize, FieldValue)| {
            if let Some(mut ed) = (*editing).clone() {
                if let Some(s) = ed.states.get_mut(index) {
                    s.value = value;
                }
                editing.set(Some(ed));
            }
        })
    };
    let close = {
        let editing = editing.clone();
        Callback::from(move |_| editing.set(None))
    };
    let save = {
        let editing = editing.clone();
        let auth = auth.clone();
        let reload = reload.clone();
        let on_toast = on_toast.clone();
        let ed = ed.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();
            let mut saving = ed.clone();
            saving.saving = true;
            editing.set(Some(saving));
            let body = settings_payload(&ed.fields, &ed.states);
            let editing = editing.clone();
            let auth = auth.clone();
            let reload = reload.clone();
            let on_toast = on_toast.clone();
            let ed = ed.clone();
            spawn_local(async move {
                let url = format!("/Plugins/{}/Configuration", ed.plugin.id);
                match api::post_empty(&url, Some(&auth.token), Some(&body)).await {
                    Ok(()) => {
                        on_toast.emit("Plugin settings saved".into());
                        editing.set(None);
                        reload.set(*reload + 1);
                    }
                    Err(err) => {
                        let errors = parse_field_errors(&err);
                        if errors.is_empty() {
                            on_toast.emit(format!("Saving failed: {err}"));
                        }
                        editing.set(Some(Editing { errors, saving: false, ..ed }));
                    }
                }
            });
        })
    };

    let mut groups: Vec<Option<String>> = Vec::new();
    for f in ed.fields.iter().filter(|f| !f.hidden) {
        if !groups.contains(&f.group) {
            groups.push(f.group.clone());
        }
    }
    html! {
        <div class="jf-admin-form-wrap">
            <form class="jf-settings-form" onsubmit={save}>
                <h2 class="jf-settings-section-title">{format!("{} settings", ed.plugin.name)}</h2>
                {
                    if ed.fields.iter().all(|f| f.hidden) {
                        html! { <p class="jf-field-help">{"This plugin has no settings."}</p> }
                    } else {
                        html! {}
                    }
                }
                { ed.errors.get("_").map(|m| html! { <div class="jf-field-error">{m}</div> }).unwrap_or_default() }
                {
                    for groups.iter().map(|g| html! {
                        <>
                            { g.as_ref().map(|g| html! { <h3 class="jf-settings-subtitle">{g}</h3> }).unwrap_or_default() }
                            {
                                for ed.fields.iter().enumerate()
                                    .filter(|(_, f)| !f.hidden && &f.group == g)
                                    .map(|(i, f)| render_field(i, f, &ed.states[i].value, ed.errors.get(&f.key), &set_value))
                            }
                        </>
                    })
                }
                <div class="jf-plugin-actions">
                    <button type="submit" class="jf-btn-primary" disabled={ed.saving}>{if ed.saving { "Saving…" } else { "Save" }}</button>
                    <button type="button" class="jf-btn-secondary" onclick={close}>{"Cancel"}</button>
                </div>
            </form>
        </div>
    }
}

fn render_field(
    index: usize,
    f: &PluginSettingField,
    value: &FieldValue,
    error: Option<&String>,
    set_value: &Callback<(usize, FieldValue)>,
) -> Html {
    let help = f.help.as_ref().map(|h| html! { <div class="jf-field-help">{h}</div> }).unwrap_or_default();
    let error = error.map(|e| html! { <div class="jf-field-error">{e}</div> }).unwrap_or_default();
    let label = if f.required { format!("{} *", f.label) } else { f.label.clone() };
    let input = match value {
        FieldValue::Text(t) => {
            let set_value = set_value.clone();
            html! {
                <input class="jf-input" value={t.clone()} oninput={Callback::from(move |e: InputEvent| {
                    let i: HtmlInputElement = e.target_unchecked_into();
                    set_value.emit((index, FieldValue::Text(i.value())));
                })} />
            }
        }
        FieldValue::Secret { is_set, new_value, cleared } => {
            let (is_set, cleared) = (*is_set, *cleared);
            let set_typed = set_value.clone();
            let set_cleared = set_value.clone();
            let placeholder = if cleared {
                "Will be cleared"
            } else if is_set {
                "Saved — type to replace"
            } else {
                "Not set"
            };
            html! {
                <div class="jf-plugin-secret">
                    <input class="jf-input" type="password" autocomplete="new-password" placeholder={placeholder}
                        value={new_value.clone()}
                        oninput={Callback::from(move |e: InputEvent| {
                            let i: HtmlInputElement = e.target_unchecked_into();
                            set_typed.emit((index, FieldValue::Secret { is_set, new_value: i.value(), cleared: false }));
                        })} />
                    <span class={classes!("jf-plugin-secret-state", is_set.then_some("set"))}>{if is_set { "Set" } else { "Not set" }}</span>
                    {
                        if is_set && !cleared {
                            html! {
                                <button type="button" class="jf-btn-secondary" onclick={Callback::from(move |_| {
                                    set_cleared.emit((index, FieldValue::Secret { is_set, new_value: String::new(), cleared: true }));
                                })}>{"Clear"}</button>
                            }
                        } else {
                            html! {}
                        }
                    }
                </div>
            }
        }
        FieldValue::Number(t) => {
            let set_value = set_value.clone();
            html! {
                <input class="jf-input" type="number" value={t.clone()}
                    min={f.min.map(|m| m.to_string())} max={f.max.map(|m| m.to_string())}
                    step={if f.integer { "1" } else { "any" }}
                    oninput={Callback::from(move |e: InputEvent| {
                        let i: HtmlInputElement = e.target_unchecked_into();
                        set_value.emit((index, FieldValue::Number(i.value())));
                    })} />
            }
        }
        FieldValue::Bool(b) => {
            let set_value = set_value.clone();
            let checked = *b;
            return html! {
                <div class="jf-field">
                    <label class="jf-plugin-check">
                        <input type="checkbox" checked={checked} onchange={Callback::from(move |_| {
                            set_value.emit((index, FieldValue::Bool(!checked)));
                        })} />
                        <span>{label}</span>
                    </label>
                    {help}
                    {error}
                </div>
            };
        }
        FieldValue::Select(v) => {
            let set_value = set_value.clone();
            html! {
                <select class="jf-input" onchange={Callback::from(move |e: Event| {
                    let s: HtmlSelectElement = e.target_unchecked_into();
                    set_value.emit((index, FieldValue::Select(s.value())));
                })}>
                    { if f.required { html! {} } else { html! { <option value="" selected={v.is_empty()}>{"—"}</option> } } }
                    { for f.options.iter().map(|o| html! { <option value={o.value.clone()} selected={&o.value == v}>{&o.label}</option> }) }
                </select>
            }
        }
        FieldValue::Multi(vs) => {
            html! {
                <div class="jf-plugin-multi">
                    {
                        for f.options.iter().map(|o| {
                            let set_value = set_value.clone();
                            let selected = vs.contains(&o.value);
                            let vs = vs.clone();
                            let value = o.value.clone();
                            html! {
                                <label class="jf-plugin-check">
                                    <input type="checkbox" checked={selected} onchange={Callback::from(move |_| {
                                        let mut next = vs.clone();
                                        if selected { next.retain(|x| x != &value) } else { next.push(value.clone()) }
                                        set_value.emit((index, FieldValue::Multi(next)));
                                    })} />
                                    <span>{&o.label}</span>
                                </label>
                            }
                        })
                    }
                </div>
            }
        }
        FieldValue::List(text) => {
            let set_value = set_value.clone();
            html! {
                <textarea class="jf-input" rows="3" value={text.clone()} oninput={Callback::from(move |e: InputEvent| {
                    let t: HtmlTextAreaElement = e.target_unchecked_into();
                    set_value.emit((index, FieldValue::List(t.value())));
                })} />
            }
        }
    };
    html! {
        <div class="jf-field">
            <label>{label}</label>
            {input}
            {help}
            {error}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn field(key: &str, t: &str) -> PluginSettingField {
        serde_json::from_value(json!({"key": key, "label": key, "type": t})).unwrap()
    }

    #[test]
    fn untouched_secret_is_sent_as_null() {
        let fields = vec![field("apiKey", "secret"), field("n", "number")];
        let states = settings_form_state(&fields, &json!({"apiKey": null, "apiKey__set": true, "n": 2}));
        assert_eq!(states[0].value, FieldValue::Secret { is_set: true, new_value: String::new(), cleared: false });
        assert_eq!(settings_payload(&fields, &states), json!({"apiKey": null, "n": 2.0}));
    }

    #[test]
    fn typed_and_cleared_secrets() {
        let fields = vec![field("apiKey", "secret")];
        let mut states = settings_form_state(&fields, &json!({"apiKey": null, "apiKey__set": true}));
        states[0].value = FieldValue::Secret { is_set: true, new_value: "k2".into(), cleared: false };
        assert_eq!(settings_payload(&fields, &states), json!({"apiKey": "k2"}));
        states[0].value = FieldValue::Secret { is_set: true, new_value: String::new(), cleared: true };
        assert_eq!(settings_payload(&fields, &states), json!({"apiKey": ""}));
    }

    #[test]
    fn list_setting_splits_lines() {
        let fields = vec![field("langs", "list")];
        let states = settings_form_state(&fields, &json!({"langs": ["en", "de"]}));
        assert_eq!(states[0].value, FieldValue::List("en\nde".into()));
        let mut states = states;
        states[0].value = FieldValue::List(" hu \n\nen\n".into());
        assert_eq!(settings_payload(&fields, &states), json!({"langs": ["hu", "en"]}));
    }

    #[test]
    fn numbers_booleans_and_selects() {
        let mut n = field("n", "number");
        n.integer = true;
        let fields = vec![n, field("b", "boolean"), field("s", "select"), field("m", "multiselect")];
        let states = settings_form_state(&fields, &json!({"n": 3, "b": true, "s": "a", "m": ["x"]}));
        assert_eq!(settings_payload(&fields, &states), json!({"n": 3, "b": true, "s": "a", "m": ["x"]}));
        let mut empty = states.clone();
        empty[0].value = FieldValue::Number(String::new());
        assert_eq!(settings_payload(&fields, &empty)["n"], json!(null));
    }

    #[test]
    fn field_errors_come_from_a_400_body() {
        let err = r#"HTTP 400 Bad Request: {"Errors":{"apiKey":"API key is required"}}"#;
        let errors = parse_field_errors(err);
        assert_eq!(errors.get("apiKey").map(String::as_str), Some("API key is required"));
        assert!(parse_field_errors("HTTP 500").is_empty());
    }

    #[test]
    fn status_labels() {
        let mut p: PluginInfo = serde_json::from_value(json!({
            "Name": "X", "Version": "1", "Id": "a", "Description": "", "Status": "Active",
            "CanUninstall": true, "HasImage": false, "Ready": false
        }))
        .unwrap();
        assert_eq!(status_label(&p), "Not configured");
        p.ready = Some(true);
        assert_eq!(status_label(&p), "Active");
        p.status = "Disabled".into();
        assert_eq!(status_label(&p), "Disabled");
        p.status = "Deleted".into();
        assert_eq!(status_label(&p), "Missing");
    }
}
