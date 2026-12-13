//! How far a fragmented MP4 stream has got, read from its box headers as its bytes pass: the
//! end of the last fragment (`moof` and its `mdat`) that has passed in full, in seconds of the
//! stream's own timeline (0 at its first sample). The fMP4 muxer writes `ftyp`, an empty `moov`
//! with each track's timescale, then a `moof` + `mdat` pair per fragment.

use std::collections::HashMap;

/// `moov` and `moof` are read whole; a larger one is skipped (and nothing more is reported).
const MAX_READ_BOX: u64 = 16 * 1024 * 1024;

/// Reads an fMP4 byte stream's progress.
#[derive(Debug, Default)]
pub struct Fmp4Progress {
    /// The header of the box being read, until it is complete (8 or 16 bytes).
    header: Vec<u8>,
    /// The box being passed: its type, the bytes of it still to come (`u64::MAX` for a box that
    /// runs to the end of the stream), and whether its body is kept to be read.
    current: Option<(Box4, u64, bool)>,
    body: Vec<u8>,
    tracks: HashMap<u32, Track>,
    /// Where each track's last fragment ended, in seconds.
    ends: HashMap<u32, f64>,
    /// The end of the fragment whose `moof` was read, until its `mdat` has passed.
    pending: Option<f64>,
    sent: Option<f64>,
    /// The stream is not fMP4 as expected: nothing more is reported.
    lost: bool,
}

type Box4 = [u8; 4];

#[derive(Debug, Clone, Copy, Default)]
struct Track {
    timescale: u32,
    default_duration: u32,
}

impl Fmp4Progress {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds the next bytes of the stream. Returns the seconds sent so far when they grew.
    pub fn push(&mut self, mut bytes: &[u8]) -> Option<f64> {
        let before = self.sent;
        while !bytes.is_empty() && !self.lost {
            let Some((kind, remaining, keep)) = self.current else {
                let need = if self.header.len() >= 8 && self.header[..4] == [0, 0, 0, 1] { 16 } else { 8 };
                let take = (need - self.header.len()).min(bytes.len());
                self.header.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
                if self.header.len() == 8 && self.header[..4] == [0, 0, 0, 1] {
                    continue;
                }
                if self.header.len() == need {
                    self.start_box();
                }
                continue;
            };
            let take = remaining.min(bytes.len() as u64) as usize;
            if keep {
                self.body.extend_from_slice(&bytes[..take]);
            }
            bytes = &bytes[take..];
            let left = if remaining == u64::MAX { remaining } else { remaining - take as u64 };
            if left == 0 {
                self.current = None;
                self.end_box(kind);
            } else {
                self.current = Some((kind, left, keep));
            }
        }
        (self.sent != before).then_some(self.sent).flatten()
    }

    /// The end of the last fragment that has passed in full, if any.
    pub fn sent_secs(&self) -> Option<f64> {
        self.sent
    }

    fn start_box(&mut self) {
        let h = std::mem::take(&mut self.header);
        let size32 = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let kind: Box4 = [h[4], h[5], h[6], h[7]];
        let (size, header_len) = match size32 {
            1 => (u64::from_be_bytes(h[8..16].try_into().unwrap_or([0; 8])), 16),
            0 => (u64::MAX, 8),
            n => (n, 8),
        };
        if size != u64::MAX && size < header_len {
            self.lost = true;
            return;
        }
        let remaining = if size == u64::MAX { u64::MAX } else { size - header_len };
        let keep = matches!(&kind, b"moov" | b"moof") && remaining <= MAX_READ_BOX;
        if matches!(&kind, b"moov" | b"moof") && !keep {
            self.lost = true;
            return;
        }
        if !kind.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
            self.lost = true;
            return;
        }
        self.body.clear();
        if remaining == 0 {
            self.end_box(kind);
        } else {
            self.current = Some((kind, remaining, keep));
        }
    }

    fn end_box(&mut self, kind: Box4) {
        let body = std::mem::take(&mut self.body);
        match &kind {
            b"moov" => self.read_moov(&body),
            b"moof" => self.pending = self.read_moof(&body),
            b"mdat" => {
                if let Some(end) = self.pending.take() {
                    self.sent = Some(self.sent.map_or(end, |s| s.max(end)));
                }
            }
            _ => {}
        }
    }

    fn read_moov(&mut self, body: &[u8]) {
        for (kind, b) in children(body) {
            match &kind {
                b"trak" => {
                    let mut id = None;
                    let mut timescale = None;
                    for (k, t) in children(b) {
                        match &k {
                            b"tkhd" => id = tkhd_track_id(t),
                            b"mdia" => {
                                timescale = children(t).find(|(k, _)| k == b"mdhd").and_then(|(_, m)| mdhd_timescale(m))
                            }
                            _ => {}
                        }
                    }
                    if let (Some(id), Some(timescale)) = (id, timescale) {
                        self.tracks.entry(id).or_default().timescale = timescale;
                    }
                }
                b"mvex" => {
                    for (k, t) in children(b) {
                        if &k == b"trex" && t.len() >= 16 {
                            let id = be32(t, 4);
                            self.tracks.entry(id).or_default().default_duration = be32(t, 12);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// The fragment's end: where the track that is furthest behind has got.
    fn read_moof(&mut self, body: &[u8]) -> Option<f64> {
        for (kind, traf) in children(body) {
            if &kind != b"traf" {
                continue;
            }
            let (mut track_id, mut default_duration, mut base, mut total) = (None, None, None, 0u64);
            for (k, b) in children(traf) {
                match &k {
                    b"tfhd" if b.len() >= 8 => {
                        let flags = be32(b, 0) & 0x00ff_ffff;
                        track_id = Some(be32(b, 4));
                        let mut at = 8;
                        if flags & 0x01 != 0 {
                            at += 8;
                        }
                        if flags & 0x02 != 0 {
                            at += 4;
                        }
                        if flags & 0x08 != 0 && b.len() >= at + 4 {
                            default_duration = Some(be32(b, at));
                        }
                    }
                    b"tfdt" if b.len() >= 8 => {
                        base = if b[0] == 1 && b.len() >= 12 {
                            Some(u64::from_be_bytes(b[4..12].try_into().unwrap_or([0; 8])))
                        } else {
                            Some(be32(b, 4) as u64)
                        };
                    }
                    b"trun" if b.len() >= 8 => {
                        let track = track_id.and_then(|id| self.tracks.get(&id)).copied().unwrap_or_default();
                        let fallback = default_duration.unwrap_or(track.default_duration) as u64;
                        total += trun_duration(b, fallback);
                    }
                    _ => {}
                }
            }
            if let (Some(id), Some(base)) = (track_id, base)
                && let Some(track) = self.tracks.get(&id).filter(|t| t.timescale > 0)
            {
                self.ends.insert(id, (base + total) as f64 / track.timescale as f64);
            }
        }
        self.ends.values().copied().reduce(f64::min)
    }
}

/// The child boxes in `body`, as (type, body); stops at the first malformed one.
fn children(body: &[u8]) -> impl Iterator<Item = (Box4, &[u8])> {
    let mut rest = body;
    std::iter::from_fn(move || {
        if rest.len() < 8 {
            return None;
        }
        let size = be32(rest, 0) as usize;
        let kind: Box4 = rest[4..8].try_into().ok()?;
        let (start, size) = match size {
            1 if rest.len() >= 16 => (16, u64::from_be_bytes(rest[8..16].try_into().ok()?) as usize),
            0 => (8, rest.len()),
            n => (8, n),
        };
        if size < start || size > rest.len() {
            return None;
        }
        let child = &rest[start..size];
        rest = &rest[size..];
        Some((kind, child))
    })
}

fn be32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |v| u32::from_be_bytes(v.try_into().unwrap_or([0; 4])))
}

fn tkhd_track_id(b: &[u8]) -> Option<u32> {
    let at = if b.first() == Some(&1) { 4 + 8 + 8 } else { 4 + 4 + 4 };
    (b.len() >= at + 4).then(|| be32(b, at))
}

fn mdhd_timescale(b: &[u8]) -> Option<u32> {
    let at = if b.first() == Some(&1) { 4 + 8 + 8 } else { 4 + 4 + 4 };
    (b.len() >= at + 4).then(|| be32(b, at))
}

/// The run's duration: its samples' durations, or `default` for each when they are not listed.
fn trun_duration(b: &[u8], default: u64) -> u64 {
    let flags = be32(b, 0) & 0x00ff_ffff;
    let count = be32(b, 4) as u64;
    if flags & 0x100 == 0 {
        return count * default;
    }
    let mut at = 8;
    if flags & 0x01 != 0 {
        at += 4;
    }
    if flags & 0x04 != 0 {
        at += 4;
    }
    let per_sample = [0x100, 0x200, 0x400, 0x800].iter().filter(|f| flags & **f != 0).count() * 4;
    (0..count as usize)
        .map(|i| be32(b, at + i * per_sample) as u64)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    /// A full box: version, flags, then `body`.
    fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
        let mut b = vec![version];
        b.extend_from_slice(&flags.to_be_bytes()[1..]);
        b.extend_from_slice(body);
        bx(kind, &b)
    }

    fn u32s(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// A track: `tkhd` with its id, `mdia` with `mdhd`'s timescale.
    fn trak(track_id: u32, timescale: u32) -> Vec<u8> {
        let tkhd = full(b"tkhd", 0, 3, &u32s(&[0, 0, track_id, 0, 0]));
        let mdhd = full(b"mdhd", 0, 0, &u32s(&[0, 0, timescale, 0, 0]));
        bx(b"trak", &[tkhd, bx(b"mdia", &mdhd)].concat())
    }

    /// `trex` defaults for a track: its default sample duration.
    fn trex(track_id: u32, default_duration: u32) -> Vec<u8> {
        full(b"trex", 0, 0, &u32s(&[track_id, 1, default_duration, 0, 0]))
    }

    /// ftyp and a moov of a 90 kHz video track 1 and a 48 kHz audio track 2 (audio samples of
    /// 1024 by default).
    fn header() -> Vec<u8> {
        let moov = bx(b"moov", &[trak(1, 90_000), trak(2, 48_000), bx(b"mvex", &[trex(1, 0), trex(2, 1024)].concat())].concat());
        [bx(b"ftyp", b"isom\0\0\x02\0"), moov].concat()
    }

    /// A traf: `tfhd` (default-base-is-moof), `tfdt` (version 1) at `base`, and a `trun` with
    /// per-sample `durations`, or `count` samples of the default duration.
    fn traf(track_id: u32, base: u64, durations: Option<&[u32]>, count: u32) -> Vec<u8> {
        let tfhd = full(b"tfhd", 0, 0x020000, &track_id.to_be_bytes());
        let tfdt = full(b"tfdt", 1, 0, &base.to_be_bytes());
        let trun = match durations {
            // data-offset and sample-duration present
            Some(d) => full(b"trun", 0, 0x000101, &[u32s(&[d.len() as u32, 0]), u32s(d)].concat()),
            // data-offset only
            None => full(b"trun", 0, 0x000001, &u32s(&[count, 0])),
        };
        bx(b"traf", &[tfhd, tfdt, trun].concat())
    }

    /// One fragment: 2 s of video (48 frames of 3750 at 90 kHz) from `video_start`, and audio
    /// from `audio_start` with 94 samples of 1024 at 48 kHz (2.005 s).
    fn fragment(video_start: u64, audio_start: u64) -> Vec<u8> {
        let moof = bx(b"moof", &[traf(1, video_start, Some(&[3750; 48]), 0), traf(2, audio_start, None, 94)].concat());
        [moof, bx(b"mdat", &[0u8; 300])].concat()
    }

    fn approx(a: Option<f64>, b: f64) -> bool {
        a.is_some_and(|a| (a - b).abs() < 1e-6)
    }

    #[test]
    fn a_fragment_counts_once_its_mdat_has_passed() {
        let mut p = Fmp4Progress::new();
        assert_eq!(p.push(&header()), None);
        let frag = fragment(0, 0);
        let mdat_start = frag.len() - 308;
        assert_eq!(p.push(&frag[..mdat_start + 100]), None, "its mdat is still passing");
        assert_eq!(p.sent_secs(), None);
        // The track that is behind (video, 2.0 s; audio reaches 2.005 s) says how far it got.
        assert!(approx(p.push(&frag[mdat_start + 100..]), 2.0));
        assert!(approx(p.push(&fragment(180_000, 96_256)), 4.0));
        assert!(approx(p.sent_secs(), 4.0));
    }

    #[test]
    fn bytes_split_anywhere_give_the_same_result() {
        let stream = [header(), fragment(0, 0), fragment(180_000, 96_256)].concat();
        let mut p = Fmp4Progress::new();
        for b in &stream {
            p.push(std::slice::from_ref(b));
        }
        assert!(approx(p.sent_secs(), 4.0));
    }

    #[test]
    fn large_boxes_and_version_0_times_are_read() {
        let mut p = Fmp4Progress::new();
        p.push(&header());
        let tfhd = full(b"tfhd", 0, 0x020008, &u32s(&[1, 3750])); // default-sample-duration in tfhd
        let tfdt = full(b"tfdt", 0, 0, &u32s(&[90_000])); // version 0, from 1 s
        let trun = full(b"trun", 0, 0x000001, &u32s(&[24, 0])); // 24 samples of the default
        let moof = bx(b"moof", &bx(b"traf", &[tfhd, tfdt, trun].concat()));
        // An mdat with a 64-bit size.
        let mut mdat = 1u32.to_be_bytes().to_vec();
        mdat.extend_from_slice(b"mdat");
        mdat.extend_from_slice(&(16u64 + 50).to_be_bytes());
        mdat.extend_from_slice(&[0u8; 50]);
        assert!(approx(p.push(&[moof, mdat].concat()), 2.0));
    }

    #[test]
    fn a_stream_that_is_not_fmp4_reports_nothing() {
        let mut p = Fmp4Progress::new();
        assert_eq!(p.push(b"this is not an mp4 file at all, just text"), None);
        assert_eq!(p.push(&[0xff; 4096]), None);
        assert_eq!(p.sent_secs(), None);
    }
}
