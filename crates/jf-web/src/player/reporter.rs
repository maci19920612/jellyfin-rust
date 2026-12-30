//! The player's side of the playback reports: where it is, and whether its playback stands as
//! playing on the server.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use web_sys::HtmlVideoElement;
use yew::prelude::*;

use crate::playback_reports::{report, report_stopped_leaving, reported_last, Playing, ReportKind};

/// What the player's latest render knows of its playback. The timers and listeners that report it
/// outlive the render they were made in.
#[derive(Debug, Clone, Default)]
pub(super) struct Now {
    /// `seconds` is the last position shown.
    pub(super) playing: Playing,
    /// Where the element's time 0 lies on the item's timeline.
    pub(super) offset: f64,
}

/// The item position of an element at `element_secs`. One that hasn't begun to play its stream
/// (a new one, or one that a seek just emptied) says nothing: then it is the last one shown.
fn position(element_secs: f64, now: &Now) -> f64 {
    if element_secs > 0.05 { now.offset + element_secs } else { now.playing.seconds }
}

/// The report of a playback that stands as playing on the server if `active`. One that ended
/// starts again when it plays on; until then its pause says nothing.
fn next_report(active: bool, paused: bool) -> Option<ReportKind> {
    match (active, paused) {
        (true, _) => Some(ReportKind::Progress),
        (false, false) => Some(ReportKind::Start),
        (false, true) => None,
    }
}

/// The report of a playback whose page was left, which said that it stopped, and is shown again.
/// One that comes back paused says nothing until it plays on: a start would make it the latest
/// playback, and its old position would count over that of a device that played on meanwhile.
fn report_when_back(paused: bool) -> Option<ReportKind> {
    next_report(false, paused)
}

/// Whether the player answers a request to pause with a report. Every tab of the browser gets the
/// request. One that was paused already says nothing if another tab `reported_last`: the request
/// is for what that one plays, and the answer would put this one's item in its place.
fn answers_pause(was_paused: bool, reported_last: bool) -> bool {
    !was_paused || reported_last
}

#[derive(Clone)]
pub(super) struct Reporter {
    pub(super) token: String,
    pub(super) video: NodeRef,
    pub(super) now: Rc<RefCell<Now>>,
    /// Whether the server was told that this playback runs, and not that it stopped.
    pub(super) active: Rc<Cell<bool>>,
}

impl Reporter {
    /// Where the element is at this moment; the render's own position is up to 250 ms old.
    pub(super) fn position(&self) -> f64 {
        let element = self.video.cast::<HtmlVideoElement>().map_or(0.0, |v| v.current_time());
        position(element, &self.now.borrow())
    }

    fn playing(&self) -> Playing {
        Playing { seconds: self.position(), ..self.now.borrow().playing.clone() }
    }

    /// Reports the playback as it is. `sent` hears when the report arrived; not if none was due.
    pub(super) fn report(&self, sent: Option<Callback<()>>) {
        let playing = self.playing();
        if let Some(kind) = next_report(self.active.get(), playing.paused) {
            self.active.set(true);
            report(&self.token, kind, &playing, sent);
        }
    }

    /// Reports a pause that another device asked for, before a render knows of it. At once, also
    /// when it was paused: a device that takes the playback over waits to hear where it is.
    pub(super) fn answer_pause(&self) {
        let was_paused = std::mem::replace(&mut self.now.borrow_mut().playing.paused, true);
        if answers_pause(was_paused, reported_last()) {
            self.report(None);
        }
    }

    /// Reports a seek to `seconds`, which the element is not at yet.
    pub(super) fn report_seek(&self, seconds: f64) {
        self.now.borrow_mut().playing.seconds = seconds;
        let playing = self.now.borrow().playing.clone();
        if self.active.get() {
            report(&self.token, ReportKind::Progress, &playing, None);
        }
    }

    /// Reports the end of the playback, once.
    pub(super) fn stopped(&self) {
        if self.active.replace(false) {
            report(&self.token, ReportKind::Stopped, &self.playing(), None);
        }
    }

    /// The same while the page is being left. Answers whether there was anything to report.
    pub(super) fn stopped_leaving(&self) -> bool {
        let was_active = self.active.replace(false);
        if was_active {
            report_stopped_leaving(&self.token, &self.playing());
        }
        was_active
    }

    /// Reports the playback of a page that was left and is shown again, if it plays. Answers
    /// whether it did; `sent` hears when that report arrived.
    pub(super) fn back(&self, sent: Callback<()>) -> bool {
        // The browser may have paused the element without the player having heard of it yet.
        let paused = self.video.cast::<HtmlVideoElement>().is_none_or(|v| v.paused());
        let Some(kind) = report_when_back(paused) else {
            return false;
        };
        self.active.set(true);
        report(&self.token, kind, &Playing { paused, ..self.playing() }, Some(sent));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_position_is_the_elements_once_it_plays() {
        let now = Now { playing: Playing { seconds: 120.0, ..Playing::default() }, offset: 100.0 };
        assert_eq!(position(20.4, &now), 120.4);
        assert_eq!(position(0.0, &now), 120.0, "a stream that hasn't begun");
        assert_eq!(position(33.0, &Now { offset: 0.0, ..now }), 33.0, "direct play");
    }

    #[test]
    fn a_playback_that_ended_starts_again_only_when_it_plays_on() {
        assert_eq!(next_report(true, true), Some(ReportKind::Progress));
        assert_eq!(next_report(false, true), None);
        assert_eq!(next_report(false, false), Some(ReportKind::Start));
    }

    #[test]
    fn a_paused_tab_leaves_the_answer_to_the_one_that_plays() {
        assert!(!answers_pause(true, false));
        assert!(answers_pause(true, true), "a single paused player says where it is");
        assert!(answers_pause(false, false) && answers_pause(false, true));
    }

    #[test]
    fn a_page_that_comes_back_paused_starts_no_playback() {
        assert_eq!(report_when_back(true), None);
        assert_eq!(report_when_back(false), Some(ReportKind::Start));
    }
}
