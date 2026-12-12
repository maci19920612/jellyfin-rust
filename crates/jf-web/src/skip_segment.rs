//! The player's "Skip Intro" (or Outro, Recap…) button. It sits in the OSD layer above the
//! control bar and never moves, so a click lands where it is drawn whether the bar is shown or
//! not; hovering it keeps the OSD shown; and on touch screens the first tap skips, even while
//! that same touch brings the OSD back.

use std::cell::RefCell;
use std::rc::Rc;

use yew::prelude::*;

use crate::icons;

/// Whether the OSD hides after its idle time: only while playing, with no menu open, and with
/// the pointer over neither the control bar nor the Skip button.
pub fn osd_auto_hides(paused: bool, menu_open: bool, osd_hovered: bool, skip_hovered: bool) -> bool {
    !paused && !menu_open && !osd_hovered && !skip_hovered
}

/// Whether a touch that ends on a button presses it: not when it moved (a swipe started on it).
pub fn touch_presses(moved: bool) -> bool {
    !moved
}

#[derive(Properties, PartialEq)]
pub struct SkipSegmentProps {
    pub label: AttrValue,
    pub on_skip: Callback<()>,
    pub on_dismiss: Callback<()>,
    /// The pointer entered (`true`) or left (`false`) the button.
    pub on_hover: Callback<bool>,
}

/// A touch handler set for `action`: the touch's end presses it (unless the touch moved), and
/// cancels the click the browser would send after it, so the action runs once.
fn touch_handlers(moved: &Rc<RefCell<bool>>, action: &Callback<()>) -> (Callback<TouchEvent>, Callback<TouchEvent>, Callback<TouchEvent>) {
    let start = {
        let moved = moved.clone();
        Callback::from(move |_: TouchEvent| *moved.borrow_mut() = false)
    };
    let mv = {
        let moved = moved.clone();
        Callback::from(move |_: TouchEvent| *moved.borrow_mut() = true)
    };
    let end = {
        let (moved, action) = (moved.clone(), action.clone());
        Callback::from(move |e: TouchEvent| {
            e.prevent_default();
            e.stop_propagation();
            if touch_presses(*moved.borrow()) {
                action.emit(());
            }
        })
    };
    (start, mv, end)
}

#[function_component(SkipSegmentButton)]
pub fn skip_segment_button(props: &SkipSegmentProps) -> Html {
    let moved = use_mut_ref(|| false);
    let (skip_start, skip_move, skip_end) = touch_handlers(&moved, &props.on_skip);
    let (dismiss_start, dismiss_move, dismiss_end) = touch_handlers(&moved, &props.on_dismiss);
    let click = |action: &Callback<()>| {
        let action = action.clone();
        Callback::from(move |e: MouseEvent| {
            e.stop_propagation();
            action.emit(());
        })
    };
    let hover = |inside: bool| {
        let on_hover = props.on_hover.clone();
        Callback::from(move |_: MouseEvent| on_hover.emit(inside))
    };
    html! {
        <div class="jf-skip-segment-wrap" onmouseenter={hover(true)} onmouseleave={hover(false)}>
            <button
                type="button"
                class="jf-skip-segment-btn"
                onclick={click(&props.on_skip)}
                ontouchstart={skip_start}
                ontouchmove={skip_move}
                ontouchend={skip_end}
            >
                <span>{props.label.clone()}</span>
                {icons::skip_next(18)}
            </button>
            <button
                type="button"
                class="jf-skip-segment-dismiss"
                title="Dismiss"
                aria-label="Dismiss"
                onclick={click(&props.on_dismiss)}
                ontouchstart={dismiss_start}
                ontouchmove={dismiss_move}
                ontouchend={dismiss_end}
            >{"×"}</button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hovering_the_skip_button_keeps_the_osd() {
        assert!(osd_auto_hides(false, false, false, false));
        assert!(!osd_auto_hides(false, false, false, true), "pointer on the Skip button");
        assert!(!osd_auto_hides(false, false, true, false), "pointer on the control bar");
        assert!(!osd_auto_hides(true, false, false, false), "paused");
        assert!(!osd_auto_hides(false, true, false, false), "a menu is open");
    }

    #[test]
    fn a_tap_presses_and_a_swipe_does_not() {
        assert!(touch_presses(false));
        assert!(!touch_presses(true));
    }
}
