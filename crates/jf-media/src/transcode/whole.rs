//! The job behind an HLS stream of a whole item: its playlist lists every segment from the start
//! (see [`HlsTimeline`]), and a job makes them from the one the player asks for. All jobs of a
//! stream cut at the same places and keep the item's own times, so a segment is the same whoever
//! made it, and the player goes from one job's segments to another's without noticing.

use std::collections::VecDeque;

use super::*;
use crate::hls_timeline::{HlsTimeline, CUT_TOLERANCE_SECS};

/// The unit of all times here: MPEG-TS's own.
pub(super) const TICKS: ffmpeg::Rational = ffmpeg::Rational(1, 90_000);
pub(super) const CUT_TOLERANCE: i64 = ticks(CUT_TOLERANCE_SECS);

/// How long before its first segment a job starts to read: sound may lie earlier in the file than
/// the picture it belongs to, and the encoder needs some before the first it is to make.
const PRE_ROLL_SECS: f64 = 1.0;
/// The same for video that is encoded from a container without an index. A seek in one may end
/// between two keyframes, and nothing can be decoded before the next: this is more than the
/// 10 s that some encoders put between them.
const PRE_ROLL_WITHOUT_INDEX_SECS: f64 = 12.0;
/// How much of one stream is held back while nothing of the other comes.
const MAX_WAIT: i64 = ticks(5.0);
/// How much a file may go on after the length known of its item; the last segment holds it.
const MAX_OVERTIME_SECS: f64 = 4.0;
/// This many pictures in a row after that are the rest of the file, not damaged timestamps.
const OVERTIME_PACKETS: u32 = 30;
/// The demuxers that read a list of the keyframes from the file. Others may offer the ones they came
/// across so far.
const HAS_INDEX: [&str; 3] = ["matroska", "mov", "avi"];
/// Most leading packets without a decoding time that are kept until one has one.
const MAX_WITHOUT_DTS: usize = 16;

/// `secs` in [`TICKS`].
pub(super) const fn ticks(secs: f64) -> i64 {
    // Rounded: `f64::round` is not const.
    let exact = secs * 90_000.0;
    (if exact < 0.0 { exact - 0.5 } else { exact + 0.5 }) as i64
}

/// Which part of an item's stream a job makes: `first_segment` and what follows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WholeJob {
    pub timeline: HlsTimeline,
    pub first_segment: u64,
}

/// What a container says of its video, for the timeline of a stream that copies it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeyframeIndex {
    /// Whether the stream copies the video. If not, there are no keyframes here: they are made.
    pub copies_video: bool,
    /// Whether the container has a list of its keyframes. Without one the timeline doesn't depend on
    /// them.
    pub indexed: bool,
    /// The keyframes the container lists, in seconds of the item. Only a file's index is read,
    /// so there are few or none for a container without one.
    pub keyframes: Vec<f64>,
}

/// The source's time that is 0 on the item's timeline, in seconds.
fn start_of(ictx: &ffmpeg::format::context::Input) -> f64 {
    // SAFETY: the context is open.
    match unsafe { (*ictx.as_ptr()).start_time } {
        ffi::AV_NOPTS_VALUE => 0.0,
        start => start as f64 / f64::from(ffi::AV_TIME_BASE),
    }
}

fn has_index(ictx: &ffmpeg::format::context::Input) -> bool {
    HAS_INDEX.iter().any(|name| ictx.format().name().contains(name))
}

pub(crate) fn keyframe_index_sync(
    input_path: &Path,
    params: &HlsParams,
) -> Result<KeyframeIndex, TranscodeError> {
    ensure_ffmpeg_init();
    let mut ictx =
        crate::input::open_input(input_path).map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
    let video = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| TranscodeError::Ffmpeg("no video stream".into()))?;
    if !hls_copies_video(&video.parameters(), params) {
        return Ok(KeyframeIndex::default());
    }
    if !has_index(&ictx) {
        return Ok(KeyframeIndex {
            copies_video: true,
            indexed: false,
            keyframes: Vec::new(),
        });
    }
    let (index, time_base) = (video.index(), video.time_base());
    let zero = start_of(&ictx);
    // Matroska reads its index (the cues) on the first seek.
    let middle = ictx.duration().max(0) / 2;
    let _ = ictx.seek(middle, ..);
    let mut keyframes = Vec::new();
    // SAFETY: the stream belongs to the open context, and entries are only read here.
    unsafe {
        let stream = *(*ictx.as_ptr()).streams.add(index);
        for i in 0..ffi::avformat_index_get_entries_count(stream) {
            let entry = ffi::avformat_index_get_entry(stream, i);
            if !entry.is_null()
                && (*entry).flags() & ffi::AVINDEX_KEYFRAME != 0
                && let Some(secs) = packet_ts_seconds(Some((*entry).timestamp), time_base)
            {
                // The first frame of an MP4 is decoded a little before the item starts.
                keyframes.push((secs - zero).max(0.0));
            }
        }
    }
    Ok(KeyframeIndex {
        copies_video: true,
        indexed: true,
        keyframes,
    })
}

/// A packet on its way to a segment. Its times are in [`TICKS`], on the item's timeline.
struct Queued {
    packet: ffmpeg::Packet,
    dts: i64,
    pts: i64,
}

impl Queued {
    fn new(packet: ffmpeg::Packet) -> Option<Self> {
        let pts = packet.pts().or(packet.dts())?;
        Some(Self {
            dts: packet.dts().unwrap_or(pts),
            pts,
            packet,
        })
    }
}

/// Puts the packets of both streams in order and hands out where segments end.
struct Cutter {
    /// The start of every segment of the item.
    cuts: Vec<i64>,
    /// The segment being made.
    segment: usize,
    video: VecDeque<Queued>,
    audio: VecDeque<Queued>,
    has_audio: bool,
    /// Sound before this time belongs to the segment before the job's first. Unknown until the
    /// first picture is there.
    audio_from: Option<i64>,
    /// No more packets come.
    ended: bool,
}

/// What comes next in the output.
enum Next {
    Video(ffmpeg::Packet),
    Audio(ffmpeg::Packet),
    /// The segment being made ends here.
    Cut,
    /// More input is needed to tell.
    Wait,
}

impl Cutter {
    fn new(cuts: Vec<i64>, first_segment: usize, has_audio: bool) -> Self {
        Self {
            cuts,
            segment: first_segment,
            video: VecDeque::new(),
            audio: VecDeque::new(),
            has_audio,
            audio_from: (first_segment == 0).then_some(0),
            ended: false,
        }
    }

    /// Whether `queue` holds so much that the other stream isn't waited for any longer.
    fn waited(&self, queue: &VecDeque<Queued>) -> bool {
        let held = queue.back().map_or(0, |b| b.dts) - queue.front().map_or(0, |f| f.dts);
        self.ended || held > MAX_WAIT
    }

    fn next(&mut self) -> Next {
        // The first picture is no earlier than its segment, nor is the sound that goes with it.
        let earliest = self.audio_from.unwrap_or(self.cuts[self.segment] - CUT_TOLERANCE);
        while self.audio.front().is_some_and(|a| a.pts < earliest - CUT_TOLERANCE) {
            self.audio.pop_front();
        }
        if self.audio_from.is_none() {
            self.audio_from = match self.video.front() {
                Some(first) => Some(first.pts),
                None if self.waited(&self.audio) => Some(self.cuts[self.segment]),
                None => return Next::Wait,
            };
        }
        if let Some(from) = self.audio_from {
            while self.audio.front().is_some_and(|a| a.pts < from - CUT_TOLERANCE) {
                self.audio.pop_front();
            }
        }
        let cut = self.cuts.get(self.segment + 1).map(|cut| cut - CUT_TOLERANCE);
        let reached = |pts: i64| cut.is_some_and(|cut| pts >= cut);
        match (self.video.front(), self.audio.front()) {
            (None, None) => Next::Wait,
            (Some(_), None) if self.has_audio && !self.waited(&self.video) => Next::Wait,
            (None, Some(_)) if !self.waited(&self.audio) => Next::Wait,
            // Without a picture, the sound says where a segment ends.
            (None, Some(a)) if reached(a.pts) => self.cut(),
            (None, Some(_)) => self.pop_audio(),
            (Some(v), a) if v.packet.is_key() && reached(v.pts) => match a {
                Some(a) if a.pts < v.pts - CUT_TOLERANCE => self.pop_audio(),
                _ => self.cut(),
            },
            (Some(v), Some(a)) if a.pts < v.dts => self.pop_audio(),
            (Some(_), _) => match self.video.pop_front() {
                Some(v) => Next::Video(v.packet),
                None => Next::Wait,
            },
        }
    }

    fn cut(&mut self) -> Next {
        self.segment += 1;
        Next::Cut
    }

    fn pop_audio(&mut self) -> Next {
        self.audio.pop_front().map_or(Next::Wait, |a| Next::Audio(a.packet))
    }
}

/// Writes the segments, one MPEG-TS file each. A file has its name only once it is complete.
struct SegmentWriter<'a> {
    octx: ffmpeg::format::context::Output,
    dir: &'a Path,
    /// The unfinished file: the name can't be asked for, and no other job uses it.
    part: PathBuf,
}

/// FFmpeg's own default of `-muxdelay`.
const MUXER_DELAY_US: c_int = 700_000;
const PART_SUFFIX: &str = ".part";

/// Deletes the unfinished files in `dir`, which a job that was killed left behind. For before a new
/// job starts: one that was only cancelled may still write, but nobody needs its file.
pub(super) fn delete_unfinished(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        if entry.file_name().to_string_lossy().ends_with(PART_SUFFIX) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

impl<'a> SegmentWriter<'a> {
    /// `add_streams` describes the output's streams.
    fn new(
        dir: &'a Path,
        add_streams: impl FnOnce(&mut ffmpeg::format::context::Output) -> Result<(), ffmpeg::Error>,
    ) -> Result<Self, TranscodeError> {
        let failed = |e: ffmpeg::Error| TranscodeError::Ffmpeg(e.to_string());
        let part = dir.join(format!(".{}{PART_SUFFIX}", uuid::Uuid::new_v4().simple()));
        let mut octx = ffmpeg::format::output_as(&part, "mpegts").map_err(failed)?;
        add_streams(&mut octx).map_err(failed)?;
        // Every job has the same times, so none may be moved. The muxer adds twice this delay to
        // all of them, so that one below 0 (a first picture is decoded early) is none in the file.
        // SAFETY: the context is valid and its header not written yet.
        unsafe {
            (*octx.as_mut_ptr()).avoid_negative_ts = ffi::AVFMT_AVOID_NEG_TS_DISABLED;
            (*octx.as_mut_ptr()).max_delay = MUXER_DELAY_US;
        }
        octx.write_header().map_err(failed)?;
        Ok(Self { octx, dir, part })
    }

    fn write(&mut self, mut packet: ffmpeg::Packet, stream: usize) -> Result<(), TranscodeError> {
        packet.set_stream(stream);
        let Some(time_base) = self.octx.stream(stream).map(|s| s.time_base()) else {
            return Ok(());
        };
        packet.rescale_ts(TICKS, time_base);
        match packet.write(&mut self.octx) {
            Ok(_) => Ok(()),
            // A damaged packet is left out; a full disk ends the job.
            Err(ffmpeg::Error::InvalidData) | Err(ffmpeg::Error::Other { errno: libc::EINVAL }) => Ok(()),
            Err(e) => Err(TranscodeError::Ffmpeg(format!("write segment: {e}"))),
        }
    }

    /// Completes the file as segment `index` and, if there is a next one, starts its file.
    fn finish(&mut self, index: u64, more: bool) -> Result<(), TranscodeError> {
        let failed = |code: c_int| match code {
            code if code < 0 => Err(TranscodeError::Ffmpeg(format!(
                "write segment: {}",
                ffmpeg::Error::from(code)
            ))),
            _ => Ok(()),
        };
        // SAFETY: the context is valid. A null packet writes out what the muxer holds back, and
        // `pb` is only replaced while nothing is.
        unsafe {
            let ctx = self.octx.as_mut_ptr();
            failed(ffi::av_write_frame(ctx, ptr::null_mut()))?;
            failed(ffi::avio_closep(&mut (*ctx).pb))?;
        }
        std::fs::rename(&self.part, hls_segment_path(self.dir, index))?;
        if !more {
            return Ok(());
        }
        let path = CString::new(self.part.as_os_str().as_encoded_bytes())
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        // SAFETY: as above; the strings live through the calls.
        unsafe {
            let ctx = self.octx.as_mut_ptr();
            failed(ffi::avio_open(&mut (*ctx).pb, path.as_ptr(), ffi::AVIO_FLAG_WRITE))?;
            // Each file starts with the tables that describe its streams.
            ffi::av_opt_set(
                (*ctx).priv_data,
                c"mpegts_flags".as_ptr(),
                c"+resend_headers".as_ptr(),
                0,
            );
        }
        Ok(())
    }
}

impl Drop for SegmentWriter<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
    }
}

/// Gives the copied packets of a video the times of the item.
struct CopiedVideo {
    time_base: ffmpeg::Rational,
    times: RemuxVideoTimestampState,
    frame_ticks: i64,
    annexb: Option<H264AnnexBConverter>,
    /// Packets that wait for one with a decoding time, `None` once there was one.
    without_dts: Option<Vec<ffmpeg::Packet>>,
}

impl CopiedVideo {
    /// Hands `packet` (and those that waited for it), ready for the segment, to `out`.
    fn push(&mut self, packet: ffmpeg::Packet, out: &mut VecDeque<Queued>) {
        let Some(waiting) = &mut self.without_dts else {
            let dts = packet.dts();
            return self.convert(packet, dts, out);
        };
        let anchor = packet.dts();
        waiting.push(packet);
        if anchor.is_none() && waiting.len() < MAX_WITHOUT_DTS {
            return;
        }
        self.flush(anchor, out);
    }

    /// Hands out what waits. `anchor` is the last one's decoding time; the ones before are a frame
    /// apart.
    fn flush(&mut self, anchor: Option<i64>, out: &mut VecDeque<Queued>) {
        let waiting = self.without_dts.take().unwrap_or_default();
        let count = waiting.len() as i64;
        for (i, packet) in waiting.into_iter().enumerate() {
            let dts = anchor.map(|a| a - (count - 1 - i as i64) * self.frame_ticks);
            self.convert(packet, dts, out);
        }
    }

    fn convert(&mut self, packet: ffmpeg::Packet, dts: Option<i64>, out: &mut VecDeque<Queued>) {
        let (dts, pts) = self.times.rebase_packet(dts.or(packet.pts()), packet.pts());
        let mut made = match (&self.annexb, packet.data()) {
            (Some(conv), Some(data)) => {
                let converted = conv.convert_avcc_packet(data, packet.is_key());
                if converted.is_empty() {
                    return;
                }
                let mut made = ffmpeg::Packet::copy(&converted);
                made.set_flags(packet.flags());
                made.set_duration(packet.duration());
                made
            }
            _ => packet,
        };
        made.set_dts(Some(dts));
        made.set_pts(Some(pts));
        made.set_position(-1);
        made.rescale_ts(self.time_base, TICKS);
        out.extend(Queued::new(made));
    }
}

/// Makes the segments from `job.first_segment` to the end of the item, held back by `pacer`.
/// `on_segment` hears of each finished one. Segments past the end of the file, whose container
/// promised more, hold nothing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_whole_hls_sync(
    input_path: &Path,
    output_dir: &Path,
    params: &HlsParams,
    hwaccel_device: Option<&str>,
    job: &WholeJob,
    cancel: &AtomicBool,
    pacer: &HlsPacer,
    on_segment: &mut dyn FnMut(u64),
) -> Result<(), TranscodeError> {
    let failed = |e: ffmpeg::Error| TranscodeError::Ffmpeg(e.to_string());
    ensure_ffmpeg_init();
    let first_segment = job.first_segment;
    let start_secs = job
        .timeline
        .start_of(first_segment)
        .ok_or_else(|| TranscodeError::Ffmpeg("no such segment".into()))?;
    let count = job.timeline.segment_count();
    let cuts: Vec<i64> = (0..count).filter_map(|i| job.timeline.start_of(i)).map(ticks).collect();
    let start = ticks(start_secs);

    let mut ictx = crate::input::open_input(input_path).map_err(failed)?;
    let zero_secs = start_of(&ictx);
    let copies_video = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .is_some_and(|video| hls_copies_video(&video.parameters(), params));
    let pre_roll = if copies_video || has_index(&ictx) {
        PRE_ROLL_SECS
    } else {
        PRE_ROLL_WITHOUT_INDEX_SECS
    };
    if start_secs > pre_roll {
        let ts = ((zero_secs + start_secs - pre_roll) * f64::from(ffi::AV_TIME_BASE)) as i64;
        let _ = ictx.seek(ts, ..ts);
    }

    let video_stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| TranscodeError::Ffmpeg("no video stream".into()))?;
    let in_vid_idx = video_stream.index();
    let in_vid_tb = video_stream.time_base();
    let in_vid_fps = video_stream.avg_frame_rate();
    let in_vid_sar: ffmpeg::Rational =
        unsafe { (*video_stream.as_ptr()).sample_aspect_ratio.into() };
    let in_vid_params = video_stream.parameters();
    let audio_info = select_audio_stream(&ictx, params.audio_stream_index)
        .map(|s| (s.index(), s.time_base(), s.parameters()));

    let frame_dur = estimate_frame_duration(in_vid_fps, in_vid_tb);
    let (mut encoded, mut copied) = if copies_video {
        let zero = (zero_secs / f64::from(in_vid_tb)).round() as i64;
        let copied = CopiedVideo {
            time_base: in_vid_tb,
            times: RemuxVideoTimestampState::starting_at(frame_dur, zero),
            frame_ticks: frame_dur,
            annexb: unsafe { H264AnnexBConverter::from_codecpar(in_vid_params.as_ptr()) },
            without_dts: Some(Vec::new()),
        };
        (None, Some(copied))
    } else {
        let clock = VideoClock {
            time_base: in_vid_tb,
            zero_secs,
            from: start,
            next_cut: first_segment as usize,
            cuts: cuts.clone(),
            last: None,
            frame_ticks: ticks(frame_dur as f64 * f64::from(in_vid_tb)),
        };
        let encoder = VideoTranscoder::with_clock(
            in_vid_params.clone(),
            in_vid_fps,
            in_vid_sar,
            params.hwaccel,
            hwaccel_device,
            params.max_height,
            params.video_bitrate as usize,
            false,
            Some(clock),
        )?;
        (Some(encoder), None)
    };
    let mut audio_tx = match &audio_info {
        Some((_, time_base, p)) => {
            let mut atx = AudioTranscoder::new(p.clone(), params.audio_bitrate as usize)?;
            let end = cuts.last().map_or(0.0, |last| *last as f64 / 90_000.0) + 3_600.0;
            atx.keep_time(*time_base, zero_secs, end);
            Some(atx)
        }
        None => None,
    };

    const VIDEO: usize = 0;
    const AUDIO: usize = 1;
    let mut writer = SegmentWriter::new(output_dir, |octx| {
        let mut s = octx.add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::H264))?;
        match &encoded {
            Some(vtx) => s.set_parameters(&vtx.encoder),
            None => s.set_parameters(in_vid_params),
        }
        // SAFETY: the stream was just added and has its parameters.
        unsafe {
            let par = (*s.as_mut_ptr()).codecpar;
            (*par).codec_tag = 0;
            if let Some(conv) = copied.as_ref().and_then(|c| c.annexb.as_ref()) {
                conv.apply_annexb_extradata(par);
            }
        }
        if let Some(atx) = &audio_tx {
            let mut s = octx.add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::AAC))?;
            s.set_parameters(&atx.encoder);
            // SAFETY: as above.
            unsafe {
                (*(*s.as_mut_ptr()).codecpar).codec_tag = 0;
            }
        }
        Ok(())
    })?;

    let mut cutter = Cutter::new(cuts, first_segment as usize, audio_tx.is_some());
    // Writes what is in order by now.
    let mut write_out = |cutter: &mut Cutter| -> Result<(), TranscodeError> {
        loop {
            let segment = cutter.segment as u64;
            match cutter.next() {
                Next::Video(packet) => writer.write(packet, VIDEO)?,
                Next::Audio(packet) => writer.write(packet, AUDIO)?,
                Next::Cut => {
                    writer.finish(segment, true)?;
                    on_segment(segment);
                }
                Next::Wait => break,
            }
        }
        if cutter.ended {
            for segment in cutter.segment as u64..count {
                writer.finish(segment, segment + 1 < count)?;
                on_segment(segment);
            }
        }
        Ok(())
    };

    // The presentation time of the keyframe a copied video starts with.
    let mut first_key: Option<f64> = None;
    let start_secs = start_secs - CUT_TOLERANCE_SECS;
    let end_secs = zero_secs + job.timeline.duration() + MAX_OVERTIME_SECS;
    let mut overtime = 0;
    for (stream, packet) in ictx.packets() {
        if cancel.load(Ordering::SeqCst) {
            return Ok(());
        }
        let index = stream.index();
        let at = packet_ts_seconds(packet.pts().or(packet.dts()), stream.time_base());
        if at.is_some_and(|at| at > end_secs) {
            if index == in_vid_idx {
                overtime += 1;
                if overtime >= OVERTIME_PACKETS {
                    break;
                }
            }
            continue;
        }
        if index == in_vid_idx {
            overtime = 0;
        }
        if index == in_vid_idx {
            if !pacer.wait_until_wanted(cutter.segment as u64, cancel) {
                return Ok(());
            }
            if let Some(vtx) = encoded.as_mut() {
                let _ = vtx.process_packet(Some(&packet), |out| {
                    cutter.video.extend(Queued::new(out.clone()));
                    Ok(())
                });
            } else if let Some(copied) = copied.as_mut() {
                let at = packet_ts_seconds(packet.pts().or(packet.dts()), in_vid_tb);
                let at = at.map(|at| at - zero_secs);
                match (first_key, at) {
                    (None, Some(at)) if packet.is_key() && (first_segment == 0 || at >= start_secs) => {
                        first_key = Some(at);
                    }
                    (None, _) => continue,
                    // Pictures shown before that keyframe need the ones before it.
                    (Some(first), Some(at)) if at < first => continue,
                    _ => {}
                }
                copied.push(packet, &mut cutter.video);
            }
        } else if let Some((audio_idx, _, _)) = audio_info
            && index == audio_idx
            && let Some(atx) = audio_tx.as_mut()
        {
            let enc_tb = atx.encoder.time_base();
            let _ = atx.process_packet(Some(&packet), |out| {
                out.rescale_ts(enc_tb, TICKS);
                cutter.audio.extend(Queued::new(out.clone()));
                Ok(())
            });
        } else {
            continue;
        }
        write_out(&mut cutter)?;
    }

    if let Some(vtx) = encoded.as_mut() {
        let _ = vtx.process_packet(None, |out| {
            cutter.video.extend(Queued::new(out.clone()));
            Ok(())
        });
    }
    if let Some(copied) = copied.as_mut() {
        copied.flush(None, &mut cutter.video);
    }
    if let Some(atx) = audio_tx.as_mut() {
        let enc_tb = atx.encoder.time_base();
        let _ = atx.process_packet(None, |out| {
            out.rescale_ts(enc_tb, TICKS);
            cutter.audio.extend(Queued::new(out.clone()));
            Ok(())
        });
    }
    cutter.ended = true;
    write_out(&mut cutter)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::transcode::tests::{ffmpeg, limits_test_dir as test_dir};

    /// 40 s of video with keyframes at irregular times, see [`make_clip_with`].
    fn make_clip(dir: &Path, name: &str) -> PathBuf {
        make_clip_with(dir, name, "0,3,5,11.4,12,19,24.2,33")
    }

    /// 40 s of H.264 with B-frames and keyframes at the times `keyframes`, and AC-3 sound, in the
    /// container `name` ends in.
    pub(in crate::transcode) fn make_clip_with(dir: &Path, name: &str, keyframes: &str) -> PathBuf {
        let clip = dir.join(name);
        let status = std::process::Command::new(ffmpeg())
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=duration=40:size=320x240:rate=25"])
            .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=40:sample_rate=48000"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-bf", "2"])
            .args(["-g", "9999", "-sc_threshold", "0", "-force_key_frames", keyframes])
            .args(["-c:a", "ac3", "-ac", "2"])
            .arg(&clip)
            .status()
            .expect("run ffmpeg");
        assert!(status.success());
        clip
    }

    fn copying() -> HlsParams {
        HlsParams {
            max_height: None,
            ..HlsParams::default()
        }
    }

    fn encoding() -> HlsParams {
        HlsParams {
            force_video_transcode: true,
            ..copying()
        }
    }

    /// Runs a job into `dir` that isn't held back.
    fn run(clip: &Path, dir: &Path, params: &HlsParams, timeline: &HlsTimeline, first_segment: u64) -> Vec<u64> {
        std::fs::create_dir_all(dir).unwrap();
        let client = Arc::new(AtomicU64::new(u64::MAX));
        let job = WholeJob {
            timeline: timeline.clone(),
            first_segment,
        };
        let mut finished = Vec::new();
        run_whole_hls_sync(
            clip,
            dir,
            params,
            None,
            &job,
            &AtomicBool::new(false),
            &HlsPacer::new(&client, 0),
            &mut |segment| finished.push(segment),
        )
        .unwrap();
        finished
    }

    /// The times (seconds) of a segment's packets, and whether the first picture is a keyframe.
    #[derive(Debug, Default)]
    pub(in crate::transcode) struct Segment {
        pub(in crate::transcode) video: Vec<f64>,
        audio: Vec<f64>,
        pub(in crate::transcode) starts_with_keyframe: bool,
    }

    pub(in crate::transcode) fn read(dir: &Path, index: u64) -> Segment {
        let mut segment = Segment::default();
        let Ok(mut ictx) = crate::input::open_input(&hls_segment_path(dir, index)) else {
            return segment;
        };
        for (stream, packet) in ictx.packets() {
            let at = packet_ts_seconds(packet.pts(), stream.time_base()).unwrap();
            if stream.parameters().medium() == ffmpeg::media::Type::Video {
                if segment.video.is_empty() {
                    segment.starts_with_keyframe = packet.is_key();
                }
                segment.video.push(at);
            } else {
                segment.audio.push(at);
            }
        }
        segment.video.sort_by(f64::total_cmp);
        segment
    }

    fn assert_seamless(before: &[f64], after: &[f64], step: f64, what: &str) {
        let (Some(last), Some(first)) = (before.last(), after.first()) else {
            panic!("{what}: nothing on one side");
        };
        let gap = first - last;
        assert!((gap - step).abs() < 0.0015, "{what}: {gap} s from {last} to {first}, not {step}");
    }

    /// Whatever job made a segment, it holds the same pictures and sound, starts at a keyframe at
    /// the time the playlist says, and joins its neighbours without a gap or an overlap.
    fn assert_jobs_agree(clip: &Path, dir: &Path, params: &HlsParams, timeline: &HlsTimeline) {
        const AUDIO_STEP: f64 = 1024.0 / 48_000.0;
        let count = timeline.segment_count();
        let whole = dir.join("whole");
        assert_eq!(run(clip, &whole, params, timeline, 0), (0..count).collect::<Vec<_>>());
        let segments: Vec<Segment> = (0..count).map(|i| read(&whole, i)).collect();
        let zero = 2.0 * f64::from(MUXER_DELAY_US) / 1e6;
        for (i, segment) in segments.iter().enumerate() {
            assert!(segment.starts_with_keyframe, "segment {i}");
            let start = segment.video[0] - zero;
            let promised = timeline.start_of(i as u64).unwrap();
            // An MP4 lists when its keyframes are decoded, which is a little before they are shown.
            assert!((-0.0015..0.1).contains(&(start - promised)), "segment {i} starts at {start}, not {promised}");
        }
        for (i, pair) in segments.windows(2).enumerate() {
            assert_seamless(&pair[0].video, &pair[1].video, 0.04, &format!("video {i}"));
            assert_seamless(&pair[0].audio, &pair[1].audio, AUDIO_STEP, &format!("audio {i}"));
        }
        for first in 1..count {
            let again = dir.join(format!("from-{first}"));
            assert_eq!(run(clip, &again, params, timeline, first), (first..count).collect::<Vec<_>>());
            for i in first..count {
                let (made, want) = (read(&again, i), &segments[i as usize]);
                assert!(made.starts_with_keyframe);
                let same = |a: &[f64], b: &[f64]| {
                    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.0015)
                };
                assert!(same(&made.video, &want.video), "video {i} from {first}: {made:?}\n{want:?}");
                assert!(same(&made.audio, &want.audio), "audio {i} from {first}: {made:?}\n{want:?}");
            }
        }
    }

    #[test]
    fn jobs_that_copy_make_the_same_segments_wherever_they_start() {
        let dir = test_dir("copy");
        for name in ["clip.mkv", "clip.mp4"] {
            let clip = make_clip(&dir, name);
            let index = keyframe_index_sync(&clip, &copying()).unwrap();
            assert!(index.copies_video);
            let timeline = HlsTimeline::from_keyframes(&index.keyframes, 40.0, 4.0).expect(name);
            assert_eq!(timeline.segment_count(), 6, "{name}: {timeline:?}");
            assert_jobs_agree(&clip, &dir.join(format!("{name}-out")), &copying(), &timeline);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jobs_that_encode_make_the_same_segments_wherever_they_start() {
        let dir = test_dir("encode");
        let clip = make_clip(&dir, "clip.mkv");
        assert!(!keyframe_index_sync(&clip, &encoding()).unwrap().copies_video);
        let timeline = HlsTimeline::regular(40.0, 4.0).unwrap();
        assert_jobs_agree(&clip, &dir, &encoding(), &timeline);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_ends_before_its_duration_leaves_empty_segments() {
        let dir = test_dir("short");
        let clip = make_clip(&dir, "clip.mkv");
        for (name, params) in [("copy", copying()), ("encode", encoding())] {
            let out = dir.join(name);
            // The container promises 60 s and holds 40.
            let timeline = HlsTimeline::regular(60.0, 4.0).unwrap();
            assert_eq!(run(&clip, &out, &params, &timeline, 8), (8..15).collect::<Vec<_>>());
            assert!(!read(&out, 8).video.is_empty(), "{name}");
            for i in 11..15 {
                assert!(hls_segment_path(&out, i).exists(), "{name} {i}");
                assert!(read(&out, i).video.is_empty(), "{name} {i}");
            }
            let left = std::fs::read_dir(&out).unwrap().flatten();
            assert_eq!(left.filter(|e| e.file_name().to_string_lossy().ends_with(PART_SUFFIX)).count(), 0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_container_without_an_index_is_cut_after_regular_times() {
        let dir = test_dir("ts");
        let clip = make_clip(&dir, "clip.ts");
        let index = keyframe_index_sync(&clip, &copying()).unwrap();
        assert!(index.copies_video);
        assert!(index.keyframes.is_empty(), "{index:?}");
        let timeline = HlsTimeline::regular(40.0, 4.0).unwrap();
        let out = dir.join("all");
        run(&clip, &out, &copying(), &timeline, 0);
        // Keyframes at 0, 3, 5, 11.4, 12, 19, 24.2 and 33: a segment starts at the first one from
        // its time on.
        let starts: Vec<Option<i64>> = (0..10)
            .map(|i| read(&out, i).video.first().map(|at| ((at - 1.4) * 10.0).round() as i64))
            .collect();
        let tenths = [Some(0), Some(50), Some(114), Some(120), Some(190), None, Some(242), None, Some(330), None];
        assert_eq!(starts, tenths);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_job_leaves_the_unfinished_file_of_another_alone() {
        let dir = test_dir("two-writers");
        let writer = || {
            SegmentWriter::new(&dir, |octx| {
                let mut s = octx.add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::H264))?;
                // SAFETY: the stream was just added.
                unsafe {
                    let par = (*s.as_mut_ptr()).codecpar;
                    (*par).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;
                    (*par).codec_id = ffi::AVCodecID::AV_CODEC_ID_H264;
                }
                Ok(())
            })
            .unwrap()
        };
        ensure_ffmpeg_init();
        let mut new_job = writer();
        // The one it replaced only comes to this now, and then sees that it was cancelled.
        let replaced = writer();
        assert_ne!(new_job.part, replaced.part);
        drop(replaced);
        new_job.finish(3, false).expect("its file is still there");
        assert!(hls_segment_path(&dir, 3).is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encoding_starts_with_a_picture_also_without_an_index() {
        let dir = test_dir("ts-encode");
        let clip = make_clip_with(&dir, "clip.ts", "0,10,20,30");
        let timeline = HlsTimeline::regular(40.0, 4.0).unwrap();
        for first in 1..10 {
            let out = dir.join(format!("from-{first}"));
            run(&clip, &out, &encoding(), &timeline, first);
            for i in first..10 {
                let made = read(&out, i);
                assert_eq!(made.video.len(), 100, "segment {i} from {first}");
                assert!(made.starts_with_keyframe, "segment {i} from {first}");
                assert!((made.video[0] - 1.4 - i as f64 * 4.0).abs() < 0.05, "segment {i} from {first}");
                assert!(made.audio.len() > 180, "segment {i} from {first}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_longer_than_its_duration_is_not_put_into_the_last_segment() {
        let dir = test_dir("long");
        let clip = make_clip(&dir, "clip.mkv");
        for (name, params) in [("copy", copying()), ("encode", encoding())] {
            let out = dir.join(name);
            // The file holds 40 s.
            let timeline = HlsTimeline::regular(16.0, 4.0).unwrap();
            assert_eq!(run(&clip, &out, &params, &timeline, 1), [1, 2, 3]);
            let last = read(&out, 3);
            for end in [last.video.last(), last.audio.last()] {
                let end = end.unwrap() - 1.4;
                assert!((15.9..22.0).contains(&end), "{name}: ends at {end}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
