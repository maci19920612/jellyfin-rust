//! The seek bar's loaded layer: which parts of the item the `<video>` element has loaded.

/// Loaded ranges this close together (seconds) are drawn as one.
const MERGE_GAP_SECS: f64 = 0.5;
/// Fractions are rounded to this many steps of the bar, so growth below a pixel doesn't change
/// them, and doesn't render the player again.
const BAR_STEPS: f64 = 10_000.0;

/// Where the element's time 0 lies on the item's timeline. A stream of the whole item (see
/// `plays_whole_item`) has the item's own timeline, even when `base_offset` holds a resume position
/// (the element seeks there itself). Any other starts its timestamps at 0 at `base_offset`.
pub(super) fn element_time_offset(whole_item: bool, base_offset: f64) -> f64 {
    if whole_item { 0.0 } else { base_offset }
}

/// The element's loaded ranges (element seconds) as sorted, separate fractions of the item's
/// `duration`. Ranges are shifted by `offset` (`element_time_offset`) and clamped to the item;
/// non-finite and empty ones are dropped. Nothing without a valid duration.
pub(super) fn loaded_fractions(ranges: &[(f64, f64)], offset: f64, duration: f64) -> Vec<(f64, f64)> {
    if !(duration.is_finite() && duration > 0.0 && offset.is_finite()) {
        return Vec::new();
    }
    let mut spans: Vec<(f64, f64)> = ranges
        .iter()
        .filter(|(start, end)| start.is_finite() && end.is_finite())
        .map(|&(start, end)| {
            (
                (start + offset).clamp(0.0, duration),
                (end + offset).clamp(0.0, duration),
            )
        })
        .filter(|(start, end)| end > start)
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start - last.1 <= MERGE_GAP_SECS => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }

    let to_step = |secs: f64| (secs / duration * BAR_STEPS).round() / BAR_STEPS;
    let mut fracs: Vec<(f64, f64)> = Vec::with_capacity(merged.len());
    for (start, end) in merged {
        let (start, end) = (to_step(start), to_step(end));
        match fracs.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ if end > start => fracs.push((start, end)),
            _ => {}
        }
    }
    fracs
}

/// `fracs` with the part of a remux or transcode the server has sent added: `sent` seconds of
/// the stream's own timeline, which starts at `offset` on the item's. The element reports only
/// what it has parsed as loaded. Nothing is added without a positive `sent`.
pub(super) fn loaded_with_sent(fracs: &[(f64, f64)], sent: Option<f64>, offset: f64, duration: f64) -> Vec<(f64, f64)> {
    let Some(sent) = sent.filter(|s| s.is_finite() && *s > 0.0) else {
        return fracs.to_vec();
    };
    let mut all: Vec<(f64, f64)> = fracs.to_vec();
    all.extend(loaded_fractions(&[(0.0, sent)], offset, duration));
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(all.len());
    for (start, end) in all {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Where fraction `frac` of the item lies on the track.
fn bar_position(frac: f64) -> String {
    if frac <= 0.0 {
        "0%".to_string()
    } else if frac >= 1.0 {
        "100%".to_string()
    } else {
        format!("calc(7px + (100% - 14px) * {frac:.4})")
    }
}

/// The `--jf-range-loaded` background layer for `fracs`: `none`, or a gradient that is
/// transparent outside the ranges. A fraction lies where the played fill (`--jf-range-fill`)
/// puts it, at the 14px thumb's centre, and the ends of the item at the ends of the track.
pub(super) fn loaded_gradient_css(fracs: &[(f64, f64)]) -> String {
    if fracs.is_empty() {
        return "none".to_string();
    }
    let stops: Vec<String> = fracs
        .iter()
        .map(|&(start, end)| {
            let (start, end) = (bar_position(start), bar_position(end));
            format!(
                "transparent {start}, var(--jf-range-loaded-color) {start}, \
                 var(--jf-range-loaded-color) {end}, transparent {end}"
            )
        })
        .collect();
    format!("linear-gradient(to right, {})", stops.join(", "))
}

/// The loaded fractions, and the seek generation, so the `<video>` element, they were read from.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct LoadedBar {
    pub(super) generation: u64,
    pub(super) fracs: Vec<(f64, f64)>,
}

/// The fractions to draw for the current seek `generation`: none of an element whose stream a
/// seek, a quality or an audio change has replaced, whatever order its events arrived in, and
/// none while `casting` (`playing_on_receiver`).
pub(super) fn loaded_for(bar: &LoadedBar, generation: u64, casting: bool) -> &[(f64, f64)] {
    if bar.generation == generation && !casting { &bar.fracs } else { &[] }
}

/// Seconds loaded past `position` (item seconds) in the drawn range that holds it, or 0 when
/// the position isn't loaded. A position up to `MERGE_GAP_SECS` before a range counts as in it,
/// as such gaps are drawn as one range.
pub(super) fn loaded_ahead_secs(fracs: &[(f64, f64)], position: f64, duration: f64) -> f64 {
    if !(duration.is_finite() && duration > 0.0 && position.is_finite()) {
        return 0.0;
    }
    fracs
        .iter()
        .map(|&(start, end)| (start * duration, end * duration))
        .find(|&(start, end)| start - MERGE_GAP_SECS <= position && position <= end)
        .map_or(0.0, |(_, end)| end - position)
}

/// Whether playback has moved to a cast receiver, so the local element's ranges say nothing: this
/// player handed the stream to a connected session and paused the local element. A session that
/// was already connected when the player opened leaves the local video playing, and the user may
/// play locally again, for example after the receiver ended the session.
pub(super) fn playing_on_receiver(
    session_connected: bool,
    handed_off_here: bool,
    local_paused: bool,
) -> bool {
    session_connected && handed_off_here && local_paused
}

/// The element's buffered ranges; a range whose bounds can't be read is left out.
pub(super) fn buffered_ranges(video: &web_sys::HtmlMediaElement) -> Vec<(f64, f64)> {
    let ranges = video.buffered();
    (0..ranges.length())
        .filter_map(|i| Some((ranges.start(i).ok()?, ranges.end(i).ok()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seconds_the_server_has_sent_extend_the_loaded_bar() {
        // A 100 s item transcoded from 20 s: the element has parsed 2.5 s, the server has sent 30.
        let element = loaded_fractions(&[(0.0, 2.5)], 20.0, 100.0);
        assert_eq!(loaded_with_sent(&element, Some(30.0), 20.0, 100.0), vec![(0.2, 0.5)]);
        // Without a figure from the server, or before anything was sent: the element's ranges.
        assert_eq!(loaded_with_sent(&element, None, 20.0, 100.0), element);
        assert_eq!(loaded_with_sent(&element, Some(0.0), 20.0, 100.0), element);
        // A range elsewhere stays apart; the sent part never runs past the item.
        let two = vec![(0.05, 0.1), (0.2, 0.225)];
        assert_eq!(loaded_with_sent(&two, Some(30.0), 20.0, 100.0), vec![(0.05, 0.1), (0.2, 0.5)]);
        assert_eq!(loaded_with_sent(&[], Some(500.0), 20.0, 100.0), vec![(0.2, 1.0)]);
    }

    #[test]
    fn direct_play_uses_the_file_timeline_and_transcodes_start_at_the_seek() {
        assert_eq!(element_time_offset(true, 60.0), 0.0);
        assert_eq!(element_time_offset(true, 0.0), 0.0);
        assert_eq!(element_time_offset(false, 60.0), 60.0);
        assert_eq!(element_time_offset(false, 0.0), 0.0);
    }

    #[test]
    fn direct_play_ranges_stay_on_the_file_timeline_when_resuming() {
        // Chrome after seeking from 3 s to 90 s; base_offset holds a resume position.
        let ranges = [(0.0, 17.82), (89.95, 116.56)];
        assert_eq!(
            loaded_fractions(&ranges, element_time_offset(true, 60.0), 120.0),
            vec![(0.0, 0.1485), (0.7496, 0.9713)]
        );
    }

    #[test]
    fn transcode_ranges_shift_by_the_start() {
        let ranges = [(0.08, 2.45)];
        assert_eq!(
            loaded_fractions(&ranges, element_time_offset(false, 60.0), 120.0),
            vec![(0.5007, 0.5204)]
        );
    }

    #[test]
    fn ranges_are_clamped_sorted_merged_and_filtered() {
        let ranges = [
            (50.0, 60.0),
            (10.0, 20.0),
            // A gap of 0.3 s is merged into the range before it; one of 0.6 s is not.
            (20.3, 30.0),
            (60.6, 70.0),
            (40.0, f64::NAN),
            (41.0, f64::INFINITY),
            (f64::NAN, 45.0),
            (f64::NEG_INFINITY, 46.0),
            (47.0, 47.0),
            (49.0, 48.0),
            (90.0, 130.0),
            (140.0, 150.0),
        ];
        assert_eq!(
            loaded_fractions(&ranges, 0.0, 100.0),
            vec![(0.1, 0.3), (0.5, 0.6), (0.606, 0.7), (0.9, 1.0)]
        );
        // A transcode's range past the end of the item is cut at the end.
        assert_eq!(loaded_fractions(&[(0.0, 50.0)], 80.0, 100.0), vec![(0.8, 1.0)]);
    }

    #[test]
    fn growth_below_a_step_of_the_bar_changes_nothing() {
        // A step of a two-hour item is 0.72 s.
        assert_eq!(
            loaded_fractions(&[(0.0, 10.0)], 0.0, 7200.0),
            loaded_fractions(&[(0.0, 10.1)], 0.0, 7200.0)
        );
        // Ranges 0.6 s apart that rounding makes touch are drawn as one.
        assert_eq!(
            loaded_fractions(&[(0.0, 10.52), (11.12, 20.0)], 0.0, 7200.0),
            vec![(0.0, 0.0028)]
        );
        // A range that rounds to nothing is not drawn.
        assert_eq!(loaded_fractions(&[(100.0, 100.2)], 0.0, 7200.0), Vec::new());
    }

    #[test]
    fn no_duration_means_no_ranges() {
        let ranges = [(0.0, 10.0)];
        assert!(loaded_fractions(&ranges, 0.0, 0.0).is_empty());
        assert!(loaded_fractions(&ranges, 0.0, -5.0).is_empty());
        assert!(loaded_fractions(&ranges, 0.0, f64::NAN).is_empty());
        assert!(loaded_fractions(&ranges, 0.0, f64::INFINITY).is_empty());
        assert!(loaded_fractions(&ranges, f64::NAN, 100.0).is_empty());
        assert!(loaded_fractions(&[], 0.0, 100.0).is_empty());
    }

    #[test]
    fn the_gradient_matches_the_played_fill() {
        assert_eq!(loaded_gradient_css(&[]), "none");
        assert_eq!(
            loaded_gradient_css(&[(0.0, 0.1485), (0.7496, 1.0)]),
            "linear-gradient(to right, \
             transparent 0%, var(--jf-range-loaded-color) 0%, \
             var(--jf-range-loaded-color) calc(7px + (100% - 14px) * 0.1485), \
             transparent calc(7px + (100% - 14px) * 0.1485), \
             transparent calc(7px + (100% - 14px) * 0.7496), \
             var(--jf-range-loaded-color) calc(7px + (100% - 14px) * 0.7496), \
             var(--jf-range-loaded-color) 100%, transparent 100%)"
        );
    }

    #[test]
    fn loaded_ahead_runs_from_the_position_to_the_end_of_its_range() {
        let fracs = [(0.0, 0.1485), (0.7496, 0.9713)];
        let ahead = |position: f64| loaded_ahead_secs(&fracs, position, 120.0);
        assert!((ahead(10.0) - 7.82).abs() < 1e-9);
        assert!((ahead(95.0) - 21.556).abs() < 1e-9);
        // A transcode's first frame can lie a little after the position it starts at.
        assert!((ahead(89.8) - 26.756).abs() < 1e-9);
        // Not loaded: in a gap, or past the last range.
        assert_eq!(ahead(50.0), 0.0);
        assert_eq!(ahead(117.0), 0.0);
        assert_eq!(loaded_ahead_secs(&[], 10.0, 120.0), 0.0);
        assert_eq!(loaded_ahead_secs(&fracs, 10.0, 0.0), 0.0);
        assert_eq!(loaded_ahead_secs(&fracs, f64::NAN, 120.0), 0.0);
    }

    #[test]
    fn ranges_of_an_older_generation_are_not_drawn() {
        let bar = LoadedBar { generation: 3, fracs: vec![(0.1, 0.2)] };
        assert_eq!(loaded_for(&bar, 3, false), &[(0.1, 0.2)]);
        assert!(loaded_for(&bar, 4, false).is_empty());
        assert!(loaded_for(&LoadedBar::default(), 1, false).is_empty());
    }

    #[test]
    fn only_a_stream_handed_to_the_receiver_counts_as_casting() {
        // This player handed playback to the receiver and paused the local element.
        assert!(playing_on_receiver(true, true, true));
        // The user plays locally again, for example after the receiver ended the session.
        assert!(!playing_on_receiver(true, true, false));
        // A session was already connected when this player opened: a local pause, or a
        // blocked autoplay, is an ordinary pause and its ranges are real.
        assert!(!playing_on_receiver(true, false, true));
        assert!(!playing_on_receiver(true, false, false));
        // No session.
        assert!(!playing_on_receiver(false, true, true));
        assert!(!playing_on_receiver(false, false, true));
    }

    #[test]
    fn nothing_is_drawn_while_casting() {
        // The local element is paused; its ranges say nothing about the receiver.
        let bar = LoadedBar { generation: 3, fracs: vec![(0.1, 0.2)] };
        assert!(loaded_for(&bar, 3, true).is_empty());
    }
}
