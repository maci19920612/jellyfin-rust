//! Where the segments of an HLS stream of a whole item start, known before any of them is made:
//! what its playlist lists, and what every job that makes some of its segments cuts at.

use serde::{Deserialize, Serialize};

/// Two timestamps this close (seconds) are the same: containers round them to a millisecond.
pub(crate) const CUT_TOLERANCE_SECS: f64 = 0.002;
/// The last segment is at least this long; what is left at the end of an item joins the segment
/// before.
const MIN_LAST_SEGMENT_SECS: f64 = 1.0;
/// The longest stretch without a keyframe in a container's index that is still believed. Encoders
/// put one every few seconds; an index with larger holes doesn't list them all.
const MAX_INDEX_GAP_SECS: f64 = 30.0;
/// The most segments a playlist lists: 55 hours at 4 s. A longer item has a wrong duration.
const MAX_SEGMENTS: usize = 50_000;

/// The segments of an item: segment `n` starts at `cuts[n]` seconds and ends where the next one
/// starts, the last one at `duration`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HlsTimeline {
    cuts: Vec<f64>,
    duration: f64,
}

impl HlsTimeline {
    /// Segments of `segment_secs` each, for video that is encoded, with a keyframe wherever one is
    /// asked for. `None` without a usable `duration`.
    pub fn regular(duration: f64, segment_secs: f64) -> Option<Self> {
        if !(duration.is_finite() && duration > 0.0 && segment_secs >= 1.0) {
            return None;
        }
        if duration / segment_secs > MAX_SEGMENTS as f64 {
            return None;
        }
        let mut cuts = vec![0.0];
        loop {
            let next = cuts.len() as f64 * segment_secs;
            if next > duration - MIN_LAST_SEGMENT_SECS {
                break;
            }
            cuts.push(next);
        }
        Some(Self { cuts, duration })
    }

    /// Segments of at least `segment_secs` that start at `keyframes` (seconds, in any order), for
    /// video that is copied. `None` if they are no believable list of the item's keyframes. With
    /// [`Self::regular`], a segment of copied video starts at the first keyframe after its time.
    pub fn from_keyframes(keyframes: &[f64], duration: f64, segment_secs: f64) -> Option<Self> {
        if !(duration.is_finite() && duration > 0.0 && segment_secs >= 1.0) {
            return None;
        }
        let mut keys: Vec<f64> = keyframes
            .iter()
            .copied()
            .filter(|k| k.is_finite() && (0.0..duration).contains(k))
            .collect();
        keys.sort_by(f64::total_cmp);
        let ends = keys.iter().copied().chain([duration]);
        let widest = ends
            .scan(0.0, |last, key| Some(key - std::mem::replace(last, key)))
            .fold(0.0, f64::max);
        if widest > MAX_INDEX_GAP_SECS {
            return None;
        }
        let mut cuts = vec![0.0];
        for key in keys {
            let since_last = key - cuts[cuts.len() - 1];
            if since_last >= segment_secs - CUT_TOLERANCE_SECS && duration - key >= MIN_LAST_SEGMENT_SECS {
                cuts.push(key);
            }
        }
        (cuts.len() <= MAX_SEGMENTS).then_some(Self { cuts, duration })
    }

    pub fn segment_count(&self) -> u64 {
        self.cuts.len() as u64
    }

    /// The length of the item, in seconds.
    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// Where segment `index` starts, in seconds; `None` past the last one.
    pub fn start_of(&self, index: u64) -> Option<f64> {
        self.cuts.get(usize::try_from(index).ok()?).copied()
    }

    /// The segment that holds `secs`; the last one for anything after the end.
    pub fn segment_at(&self, secs: f64) -> u64 {
        let after = self.cuts.partition_point(|cut| *cut <= secs + CUT_TOLERANCE_SECS);
        after.saturating_sub(1) as u64
    }

    /// The complete media playlist, a video on demand. `segment_url` names each segment. With
    /// `start_secs` the player is told to start there rather than at the beginning.
    pub fn playlist(&self, start_secs: Option<f64>, segment_url: impl Fn(u64) -> String) -> String {
        use std::fmt::Write;
        let lengths: Vec<f64> = self
            .cuts
            .iter()
            .zip(self.cuts.iter().skip(1).chain([&self.duration]))
            .map(|(start, end)| end - start)
            .collect();
        let target = lengths.iter().copied().fold(1.0, f64::max).ceil();
        let mut out = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:0\n\
             #EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n"
        );
        if let Some(start) = start_secs.filter(|s| *s > 0.0 && *s < self.duration) {
            let _ = writeln!(out, "#EXT-X-START:TIME-OFFSET={start:.3},PRECISE=YES");
        }
        for (index, length) in lengths.iter().enumerate() {
            let _ = writeln!(out, "#EXTINF:{length:.6},\n{}", segment_url(index as u64));
        }
        out.push_str("#EXT-X-ENDLIST\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_video_is_cut_at_regular_times() {
        let t = HlsTimeline::regular(10.5, 4.0).unwrap();
        assert_eq!(t.cuts, [0.0, 4.0, 8.0]);
        // A last segment of half a second would hold next to nothing.
        assert_eq!(HlsTimeline::regular(8.5, 4.0).unwrap().cuts, [0.0, 4.0]);
        assert_eq!(HlsTimeline::regular(0.4, 4.0).unwrap().cuts, [0.0]);
        for unusable in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e12] {
            assert_eq!(HlsTimeline::regular(unusable, 4.0), None, "{unusable}");
        }
    }

    #[test]
    fn copied_video_is_cut_at_its_keyframes() {
        let keys = [0.0, 1.0, 3.9, 4.1, 13.0, 16.0, 17.0, 29.5];
        let t = HlsTimeline::from_keyframes(&keys, 30.0, 4.0).unwrap();
        assert_eq!(t.cuts, [0.0, 4.1, 13.0, 17.0]);
        // In any order, with some that are no time in the item.
        let odd = [13.0, f64::NAN, 4.1, -2.0, 17.0, 99.0];
        assert_eq!(HlsTimeline::from_keyframes(&odd, 30.0, 4.0), Some(t));
    }

    #[test]
    fn an_index_with_holes_is_not_believed() {
        // What a demuxer knows of a file without an index: the start.
        assert_eq!(HlsTimeline::from_keyframes(&[0.0, 2.0], 600.0, 4.0), None);
        assert_eq!(HlsTimeline::from_keyframes(&[], 600.0, 4.0), None);
        assert_eq!(HlsTimeline::from_keyframes(&[0.0, 5.0, 50.0, 55.0], 60.0, 4.0), None);
        assert_eq!(HlsTimeline::from_keyframes(&[0.0], f64::NAN, 4.0), None);
        assert!(HlsTimeline::from_keyframes(&[0.0], 20.0, 4.0).is_some());
    }

    #[test]
    fn a_time_belongs_to_the_segment_that_started_last() {
        let t = HlsTimeline::from_keyframes(&[0.0, 5.0, 11.0], 20.0, 4.0).unwrap();
        let at = |secs| t.segment_at(secs);
        assert_eq!([at(-1.0), at(0.0), at(4.9), at(5.0), at(10.0), at(11.5), at(99.0)], [0, 0, 0, 1, 1, 2, 2]);
        assert_eq!((t.start_of(1), t.start_of(3)), (Some(5.0), None));
        assert_eq!(t.segment_count(), 3);
    }

    #[test]
    fn the_playlist_lists_the_whole_item() {
        let t = HlsTimeline::from_keyframes(&[0.0, 5.5, 11.0], 20.25, 4.0).unwrap();
        let playlist = t.playlist(None, |n| format!("s{n}"));
        assert_eq!(
            playlist,
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:0\n\
             #EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n\
             #EXTINF:5.500000,\ns0\n#EXTINF:5.500000,\ns1\n#EXTINF:9.250000,\ns2\n#EXT-X-ENDLIST\n"
        );
        let resumed = t.playlist(Some(12.5), |n| format!("s{n}"));
        assert!(resumed.contains("\n#EXT-X-START:TIME-OFFSET=12.500,PRECISE=YES\n"), "{resumed}");
        assert_eq!(t.playlist(Some(0.0), |n| format!("s{n}")), playlist);
        assert_eq!(t.playlist(Some(21.0), |n| format!("s{n}")), playlist);
    }

    #[test]
    fn an_item_longer_than_a_playlist_may_list_has_no_timeline() {
        let hours = |h: f64| h * 3600.0;
        assert!(HlsTimeline::regular(hours(55.0), 4.0).is_some());
        assert!(HlsTimeline::regular(hours(56.0), 4.0).is_none());
    }
}
