//! Tells that a playback of this browser goes on on another device, which took it over.

use gloo_events::{EventListener, EventListenerOptions};
use serde::Deserialize;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, KeyboardEvent};
use yew::prelude::*;

/// The device that took a playback over, as the server names it in its `Stop`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct TakenOverBy {
    device_name: String,
    client: String,
}

/// What was taken over, and by whom.
#[derive(Debug, Clone, PartialEq)]
pub struct TakenOver {
    pub title: String,
    pub by: TakenOverBy,
}

fn message(taken: &TakenOver) -> String {
    let device = match taken.by.device_name.trim() {
        "" => "another device",
        name => name,
    };
    let client = match taken.by.client.trim() {
        "" => String::new(),
        client => format!(" ({client})"),
    };
    format!("“{}” is now playing on {device}{client}.", taken.title)
}

#[derive(Properties, PartialEq)]
pub struct TakenOverDialogProps {
    pub taken: TakenOver,
    pub on_close: Callback<()>,
}

#[function_component(TakenOverDialog)]
pub fn taken_over_dialog(props: &TakenOverDialogProps) -> Html {
    let button = use_node_ref();
    {
        let button = button.clone();
        use_effect_with(props.taken.clone(), move |_| {
            if let Some(button) = button.cast::<HtmlElement>() {
                let _ = button.focus();
            }
        });
    }
    {
        let on_close = props.on_close.clone();
        use_effect_with((), move |_| {
            // Before the page behind sees the key, and wherever the focus is.
            let options = EventListenerOptions {
                passive: false,
                ..EventListenerOptions::run_in_capture_phase()
            };
            let document = gloo_utils::document();
            let on_key = EventListener::new_with_options(&document, "keydown", options, move |e| {
                let Some(key) = e.dyn_ref::<KeyboardEvent>() else { return };
                match key.key().as_str() {
                    "Escape" | "Enter" if !key.repeat() => on_close.emit(()),
                    // The button is all there is to go to.
                    "Escape" | "Enter" | "Tab" => {}
                    _ => return,
                }
                e.prevent_default();
                e.stop_propagation();
            });
            move || drop(on_key)
        });
    }
    let on_ok = props.on_close.reform(|_: MouseEvent| ());
    html! {
        <div class="jf-modal-backdrop">
            <div
                class="jf-modal"
                role="dialog"
                aria-modal="true"
                aria-labelledby="jf-taken-over-title"
                aria-describedby="jf-taken-over-text"
            >
                <div class="jf-modal-head">
                    <span id="jf-taken-over-title">{"Playback continued on another device"}</span>
                </div>
                <div id="jf-taken-over-text" class="jf-taken-over-text">{message(&props.taken)}</div>
                <div class="jf-modal-actions">
                    <button ref={button} type="button" class="jf-btn-primary" onclick={on_ok}>{"OK"}</button>
                </div>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_names_the_device_as_far_as_it_is_known() {
        let text = |device_name: &str, client: &str| {
            let by = TakenOverBy { device_name: device_name.into(), client: client.into() };
            message(&TakenOver { title: "Film".into(), by })
        };
        assert_eq!(text("Tablet", "Jellyfin"), "“Film” is now playing on Tablet (Jellyfin).");
        assert_eq!(text(" ", "Jellyfin"), "“Film” is now playing on another device (Jellyfin).");
        assert_eq!(text("", ""), "“Film” is now playing on another device.");
    }
}
