//! The player's "Skip Intro" (or Outro, Recap…) button. It sits in the OSD layer above the
//! control bar and never moves, so a click lands where it is drawn whether the bar is shown or
//! not; hovering it keeps the OSD shown; and on touch screens the first tap skips, even while
//! that same touch brings the OSD back.

use std::cell::RefCell;
use std::rc::Rc;

use yew::prelude::*;

use crate::icons;
use crate::models::MediaSegmentDto;

/// The segment the player acts on at `time` (seconds): the first, by start, that contains it,
/// lasts 2 s or more, has an action (`action_for` its type is not "None"; Unknown never has
/// one) and is not `done` (skipped or dismissed). Segments without an action, or already dealt
/// with, are passed over, so they never hide an overlapping one that has an action.
pub fn active_segment<'s, 'a>(
    segments: &'s [MediaSegmentDto],
    time: f64,
    action_for: impl Fn(&str) -> &'a str,
    done: impl Fn(&MediaSegmentDto) -> bool,
) -> Option<(&'s MediaSegmentDto, &'a str)> {
    segments.iter().find_map(|seg| {
        let (start, end) = (seg.start_secs(), seg.end_secs());
        if end - start < 2.0 || time < start || time >= end - 0.5 || done(seg) {
            return None;
        }
        let action = action_for(&seg.segment_type);
        (action != "None").then_some((seg, action))
    })
}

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

    fn seg(id: &str, segment_type: &str, start: i64, end: i64) -> MediaSegmentDto {
        MediaSegmentDto {
            id: id.into(),
            item_id: "item".into(),
            segment_type: segment_type.into(),
            start_ticks: start * 10_000_000,
            end_ticks: end * 10_000_000,
        }
    }

    fn action(segment_type: &str) -> &'static str {
        match segment_type {
            "Intro" => "Ask To Skip",
            "Outro" => "Auto Skip",
            _ => "None",
        }
    }

    fn found<'a>(segs: &'a [MediaSegmentDto], time: f64, done: &[&str]) -> Option<(&'a str, &'static str)> {
        active_segment(segs, time, action, |s| done.contains(&s.id.as_str())).map(|(s, a)| (s.id.as_str(), a))
    }

    #[test]
    fn segments_without_an_action_do_not_hide_one_that_has() {
        let segs = [seg("unknown", "Unknown", 0, 1400), seg("recap", "Recap", 0, 60), seg("intro", "Intro", 30, 90)];
        assert_eq!(found(&segs, 40.0, &[]), Some(("intro", "Ask To Skip")));
        assert_eq!(found(&segs, 10.0, &[]), None);
        assert_eq!(found(&segs, 89.6, &[]), None, "too close to the end");
    }

    #[test]
    fn skipped_or_dismissed_segments_do_not_hide_the_next_one() {
        let segs = [seg("intro", "Intro", 0, 60), seg("outro", "Outro", 50, 90)];
        assert_eq!(found(&segs, 55.0, &[]), Some(("intro", "Ask To Skip")));
        assert_eq!(found(&segs, 55.0, &["intro"]), Some(("outro", "Auto Skip")));
        assert_eq!(found(&segs, 55.0, &["intro", "outro"]), None);
        let short = [seg("blip", "Intro", 0, 1)];
        assert_eq!(found(&short, 0.5, &[]), None, "shorter than 2 s");
    }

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
