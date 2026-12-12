//! The seek bar's loaded layer: which parts of the item the `<video>` element has loaded.

/// Where the element's time 0 lies on the item's timeline. Direct play plays the file's own
/// timeline, even when `base_offset` holds a resume position (the element seeks there itself).
/// Every transcode, fMP4 or HLS, starts its timestamps at 0 at `base_offset`.
pub(super) fn element_time_offset(is_direct: bool, base_offset: f64) -> f64 {
    if is_direct { 0.0 } else { base_offset }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_play_uses_the_file_timeline_and_transcodes_start_at_the_seek() {
        assert_eq!(element_time_offset(true, 60.0), 0.0);
        assert_eq!(element_time_offset(true, 0.0), 0.0);
        assert_eq!(element_time_offset(false, 60.0), 60.0);
        assert_eq!(element_time_offset(false, 0.0), 0.0);
    }
}
