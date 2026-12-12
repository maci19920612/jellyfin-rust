//! The frame a video's thumbnail is taken from, as upstream Jellyfin's screen grabber takes it:
//! at 10 % of the runtime (10 s when the runtime is unknown), the most representative of the 24
//! frames from there (libavfilter's `thumbnail=n=24`), deinterlaced, and tone-mapped to SDR when
//! the video is HDR (PQ or HLG). It is scaled to at most [`MAX_WIDTH`] px wide with square
//! pixels and written as a JPEG.

use std::path::Path;

use ffmpeg_next as ffmpeg;
use ffmpeg_next::ffi;

use crate::input::{open_bounded_video_decoder, open_input};
use crate::probe::ensure_ffmpeg_init;

/// Widest thumbnail, in pixels.
pub const MAX_WIDTH: u32 = 1280;
/// Frames the most representative one is picked from.
const CANDIDATES: usize = 24;
/// Where the frame is taken when the runtime is unknown, in seconds.
const UNKNOWN_RUNTIME_OFFSET_SECS: f64 = 10.0;

/// Where in a video of `duration_secs` (if known) its thumbnail is taken from, in seconds.
pub fn grab_offset_secs(duration_secs: Option<f64>) -> f64 {
    match duration_secs {
        Some(d) if d > 0.0 => d / 10.0,
        _ => UNKNOWN_RUNTIME_OFFSET_SECS,
    }
}

/// How the video's colours are encoded, as far as tone mapping cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Sdr,
    /// HDR10 / Dolby Vision base layer (SMPTE ST 2084).
    Pq,
    /// Hybrid log-gamma (ARIB STD-B67).
    Hlg,
}

/// The filters a candidate frame goes through: deinterlacing (of frames marked interlaced only),
/// the pick of the most representative frame, tone mapping for HDR, and 8-bit 4:2:0 out.
pub fn filter_spec(transfer: Transfer, tone_map: bool) -> String {
    let mut spec = format!("yadif=mode=send_frame:deint=interlaced,thumbnail=n={CANDIDATES}");
    if let Some(filters) = tone_map_filters(transfer).filter(|_| tone_map) {
        spec.push(',');
        spec.push_str(&filters);
    }
    spec.push_str(",format=yuv420p");
    spec
}

/// The filters that tone-map `transfer` to SDR BT.709 (hable, as upstream's software path); none
/// for SDR.
fn tone_map_filters(transfer: Transfer) -> Option<String> {
    let tin = match transfer {
        Transfer::Pq => "smpte2084",
        Transfer::Hlg => "arib-std-b67",
        Transfer::Sdr => return None,
    };
    Some(format!(
        "zscale=tin={tin}:min=bt2020nc:pin=bt2020:rin=tv:t=linear:npl=100:p=bt2020,format=gbrpf32le,\
         zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv"
    ))
}

/// The size of the thumbnail of a `w`x`h` picture with sample aspect ratio `sar`: square pixels,
/// at most [`MAX_WIDTH`] wide, both sides even.
pub fn thumbnail_size(w: u32, h: u32, sar: (i32, i32)) -> (u32, u32) {
    let (num, den) = if sar.0 > 0 && sar.1 > 0 { sar } else { (1, 1) };
    let display_w = f64::from(w.max(2)) * f64::from(num) / f64::from(den);
    let out_w = display_w.min(f64::from(MAX_WIDTH));
    let out_h = out_w * f64::from(h.max(2)) / display_w;
    let even = |v: f64| (((v / 2.0).round() as u32) * 2).max(2);
    (even(out_w), even(out_h))
}

/// A new reference to `frame`'s pictures, which a filter graph may take (it resets the frames
/// it is given), leaving `frame` as it is. No pixels are copied.
pub(crate) fn frame_ref(frame: &ffmpeg::frame::Video) -> Option<ffmpeg::frame::Video> {
    // SAFETY: av_frame_clone returns a new frame referencing the same buffers, or null.
    let ptr = unsafe { ffi::av_frame_clone(frame.as_ptr()) };
    // SAFETY: `ptr` is a frame of our own, which the wrapper frees.
    (!ptr.is_null()).then(|| unsafe { ffmpeg::frame::Video::wrap(ptr) })
}

pub(crate) fn transfer_of(frame: &ffmpeg::frame::Video) -> Transfer {
    use ffmpeg::color::TransferCharacteristic as T;
    match frame.color_transfer_characteristic() {
        T::SMPTE2084 => Transfer::Pq,
        T::ARIB_STD_B67 => Transfer::Hlg,
        _ => Transfer::Sdr,
    }
}

/// A filter graph fed with the candidate frames.
struct Picker {
    graph: ffmpeg::filter::Graph,
}

impl Picker {
    fn new(first: &ffmpeg::frame::Video, time_base: ffmpeg::Rational, spec: &str) -> Result<Self, ffmpeg::Error> {
        let mut graph = ffmpeg::filter::Graph::new();
        let pix: ffi::AVPixelFormat = first.format().into();
        let sar = first.aspect_ratio();
        let args = format!(
            "video_size={}x{}:pix_fmt={}:time_base={}/{}:pixel_aspect={}/{}",
            first.width(),
            first.height(),
            pix as i32,
            time_base.numerator(),
            time_base.denominator().max(1),
            sar.numerator().max(1),
            sar.denominator().max(1),
        );
        let buffer = ffmpeg::filter::find("buffer").ok_or(ffmpeg::Error::FilterNotFound)?;
        let sink = ffmpeg::filter::find("buffersink").ok_or(ffmpeg::Error::FilterNotFound)?;
        graph.add(&buffer, "in", &args)?;
        graph.add(&sink, "out", "")?;
        graph.output("in", 0)?.input("out", 0)?.parse(spec)?;
        graph.validate()?;
        Ok(Self { graph })
    }

    /// Gives the graph `frame`, which stays as it is, so it can be given to another graph.
    fn add(&mut self, frame: &ffmpeg::frame::Video) -> Result<(), ffmpeg::Error> {
        let reference = frame_ref(frame).ok_or(ffmpeg::Error::Bug)?;
        self.graph.get("in").expect("added").source().add(&reference)
    }

    /// The picked frame, once all candidates are in.
    fn finish(mut self) -> Option<ffmpeg::frame::Video> {
        let _ = self.graph.get("in")?.source().flush();
        let mut out = ffmpeg::frame::Video::empty();
        self.graph.get("out")?.sink().frame(&mut out).ok().map(|()| out)
    }
}

/// Scales HDR frames to a size and tone-maps them, one at a time, for trickplay sheets.
pub(crate) struct ToneMapper {
    picker: Picker,
}

impl ToneMapper {
    /// A tone mapper for frames like `first` (HDR), scaled to `size` first: tone mapping is far
    /// cheaper on small pictures. An error when the filters are missing.
    pub(crate) fn new(
        first: &ffmpeg::frame::Video,
        time_base: ffmpeg::Rational,
        size: (u32, u32),
    ) -> Result<Self, String> {
        let filters = tone_map_filters(transfer_of(first)).ok_or("not an HDR frame")?;
        let spec = format!("scale=w={}:h={}:flags=bicubic,{filters},format=yuv420p", size.0, size.1);
        let picker = Picker::new(first, time_base, &spec).map_err(|e| e.to_string())?;
        Ok(Self { picker })
    }

    /// `frame` scaled and tone-mapped.
    pub(crate) fn run(&mut self, frame: &ffmpeg::frame::Video) -> Result<ffmpeg::frame::Video, String> {
        self.picker.add(frame).map_err(|e| e.to_string())?;
        let mut out = ffmpeg::frame::Video::empty();
        let mut sink = self.picker.graph.get("out").ok_or("no sink")?;
        sink.sink().frame(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }
}

/// Where to seek (in `AV_TIME_BASE` units) for `from` seconds into a file whose timestamps start at
/// `file_start` (same units): MPEG-TS recordings, for one, start far from 0.
fn seek_target(from: f64, file_start: Option<i64>) -> i64 {
    file_start.unwrap_or(0).saturating_add((from * f64::from(ffi::AV_TIME_BASE)) as i64)
}

/// Up to [`CANDIDATES`] decoded frames from `offset_secs` on (from the start when the video ends
/// before it).
fn candidates(media: &Path, offset_secs: f64) -> Result<(Vec<ffmpeg::frame::Video>, ffmpeg::Rational), String> {
    let mut ictx = open_input(media).map_err(|e| format!("could not open the file: {e}"))?;
    let stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .filter(|s| !s.disposition().contains(ffmpeg::format::stream::Disposition::ATTACHED_PIC))
        .ok_or("the file has no video stream")?;
    let index = stream.index();
    let time_base = stream.time_base();
    let start = Some(stream.start_time()).filter(|&t| t != ffi::AV_NOPTS_VALUE).unwrap_or(0);
    let mut decoder = open_bounded_video_decoder(&stream).ok_or("could not open the video decoder")?;
    let secs = |ts: i64| (ts - start) as f64 * f64::from(time_base.numerator()) / f64::from(time_base.denominator().max(1));

    // SAFETY: reads a plain field of the open format context.
    let file_start = Some(unsafe { (*ictx.as_ptr()).start_time }).filter(|&t| t != ffi::AV_NOPTS_VALUE);
    for from in [offset_secs, 0.0] {
        if from > 0.0 {
            let target = seek_target(from, file_start);
            if ictx.seek(target, ..target + 1).is_err() {
                continue;
            }
        } else {
            let _ = ictx.seek(0, ..1);
        }
        decoder.flush();
        let mut frames = Vec::new();
        let mut decoded = ffmpeg::frame::Video::empty();
        let take = |decoded: &ffmpeg::frame::Video, frames: &mut Vec<ffmpeg::frame::Video>| {
            let at = decoded.timestamp().or(decoded.pts()).map(secs);
            if at.is_none_or(|t| t >= from - 0.001) && frames.len() < CANDIDATES {
                frames.extend(frame_ref(decoded));
            }
        };
        for (s, packet) in ictx.packets() {
            if s.index() != index {
                continue;
            }
            if decoder.send_packet(&packet).is_err() {
                continue;
            }
            while decoder.receive_frame(&mut decoded).is_ok() {
                take(&decoded, &mut frames);
            }
            if frames.len() >= CANDIDATES {
                break;
            }
        }
        if frames.len() < CANDIDATES {
            let _ = decoder.send_eof();
            while decoder.receive_frame(&mut decoded).is_ok() {
                take(&decoded, &mut frames);
            }
        }
        if !frames.is_empty() {
            return Ok((frames, time_base));
        }
    }
    Err("no frame could be decoded".into())
}

/// The picked frame of `frames` after the filters; without tone mapping when the filters it
/// needs are missing, and the first frame as it is when the graph cannot be built at all.
fn pick(frames: &[ffmpeg::frame::Video], time_base: ffmpeg::Rational) -> ffmpeg::frame::Video {
    let transfer = transfer_of(&frames[0]);
    let specs = [filter_spec(transfer, true), filter_spec(transfer, false)];
    for spec in specs.iter().take(if transfer == Transfer::Sdr { 1 } else { 2 }) {
        let picked = Picker::new(&frames[0], time_base, spec).ok().and_then(|mut picker| {
            frames.iter().all(|f| picker.add(f).is_ok()).then(|| picker.finish()).flatten()
        });
        match picked {
            Some(frame) => return frame,
            None => tracing::warn!(spec = %spec, "could not pick a thumbnail frame with these filters"),
        }
    }
    frames[0].clone()
}

/// Encodes `frame` as a JPEG of [`thumbnail_size`].
fn encode(frame: &ffmpeg::frame::Video) -> Result<Vec<u8>, String> {
    let sar = frame.aspect_ratio();
    let (w, h) = thumbnail_size(frame.width(), frame.height(), (sar.numerator(), sar.denominator()));
    let mut scaler = ffmpeg::software::scaling::Context::get(
        frame.format(),
        frame.width(),
        frame.height(),
        ffmpeg::format::Pixel::YUVJ420P,
        w,
        h,
        ffmpeg::software::scaling::Flags::BICUBIC,
    )
    .map_err(|e| e.to_string())?;
    let mut scaled = ffmpeg::frame::Video::empty();
    scaler.run(frame, &mut scaled).map_err(|e| e.to_string())?;
    scaled.set_pts(Some(0));
    let qscale = crate::trickplay::jpeg_qscale(90);
    // SAFETY: a plain field of the frame.
    unsafe { (*scaled.as_mut_ptr()).quality = qscale * ffi::FF_QP2LAMBDA as i32 };
    let codec = ffmpeg::encoder::find(ffmpeg::codec::Id::MJPEG).ok_or("no MJPEG encoder")?;
    let mut enc = ffmpeg::codec::context::Context::new_with_codec(codec)
        .encoder()
        .video()
        .map_err(|e| e.to_string())?;
    enc.set_width(w);
    enc.set_height(h);
    enc.set_format(ffmpeg::format::Pixel::YUVJ420P);
    enc.set_time_base(ffmpeg::Rational::new(1, 25));
    // SAFETY: plain fields of the encoder context, set before it is opened.
    unsafe {
        (*enc.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_QSCALE as std::ffi::c_int;
        (*enc.as_mut_ptr()).global_quality = qscale * ffi::FF_QP2LAMBDA as i32;
    }
    let mut encoder = enc.open_as(codec).map_err(|e| e.to_string())?;
    encoder.send_frame(&scaled).map_err(|e| e.to_string())?;
    let _ = encoder.send_eof();
    let mut packet = ffmpeg::Packet::empty();
    encoder.receive_packet(&mut packet).map_err(|e| e.to_string())?;
    Ok(packet.data().ok_or("the encoder returned no data")?.to_vec())
}

/// The thumbnail of `media` as a JPEG.
pub fn grab(media: &Path) -> Result<Vec<u8>, String> {
    ensure_ffmpeg_init();
    let duration = {
        let ictx = open_input(media).map_err(|e| format!("could not open the file: {e}"))?;
        (ictx.duration() > 0).then(|| ictx.duration() as f64 / f64::from(ffi::AV_TIME_BASE))
    };
    let (frames, time_base) = candidates(media, grab_offset_secs(duration))?;
    encode(&pick(&frames, time_base))
}

/// Writes the thumbnail of `media` to `out` (through a temporary file, so a reader never sees
/// half of it). False when there is none.
pub fn grab_to_file(media: &Path, out: &Path) -> bool {
    let jpeg = match grab(media) {
        Ok(jpeg) => jpeg,
        Err(e) => {
            tracing::debug!(error = %e, "no thumbnail");
            return false;
        }
    };
    if let Some(parent) = out.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let temp = out.with_extension(format!("tmp.{}", uuid::Uuid::new_v4().simple()));
    if std::fs::write(&temp, &jpeg).is_ok() && std::fs::rename(&temp, out).is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(&temp);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_is_taken_at_a_tenth_of_the_runtime() {
        assert_eq!(grab_offset_secs(Some(1320.0)), 132.0);
        assert_eq!(grab_offset_secs(Some(0.0)), 10.0);
        assert_eq!(grab_offset_secs(None), 10.0);
    }

    #[test]
    fn filters_deinterlace_pick_and_tone_map_hdr_only() {
        let sdr = filter_spec(Transfer::Sdr, true);
        assert_eq!(sdr, "yadif=mode=send_frame:deint=interlaced,thumbnail=n=24,format=yuv420p");
        let pq = filter_spec(Transfer::Pq, true);
        assert!(pq.contains("zscale=tin=smpte2084") && pq.contains("tonemap=tonemap=hable"), "{pq}");
        assert!(filter_spec(Transfer::Hlg, true).contains("tin=arib-std-b67"));
        assert_eq!(filter_spec(Transfer::Pq, false), sdr);
    }

    #[test]
    fn the_seek_counts_from_the_files_first_timestamp() {
        let second = i64::from(ffi::AV_TIME_BASE);
        assert_eq!(seek_target(132.0, None), 132 * second);
        // A recording whose timestamps start at 30000 s.
        assert_eq!(seek_target(132.0, Some(30_000 * second)), 30_132 * second);
    }

    #[test]
    fn frames_given_to_the_filters_stay_as_they_are() {
        crate::probe::ensure_ffmpeg_init();
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUV420P, 64, 48);
        frame.data_mut(0).fill(100);
        frame.set_pts(Some(0));
        let mut picker = Picker::new(&frame, ffmpeg::Rational::new(1, 25), "format=yuv420p").unwrap();
        picker.add(&frame).unwrap();
        // Still there for the filters without tone mapping, or as the frame itself.
        assert_eq!((frame.width(), frame.data(0)[0]), (64, 100));
        assert_eq!(picker.finish().map(|f| f.width()), Some(64));
    }

    #[test]
    fn thumbnails_have_square_pixels_and_a_width_limit() {
        assert_eq!(thumbnail_size(1920, 1080, (1, 1)), (1280, 720));
        assert_eq!(thumbnail_size(720, 480, (32, 27)), (854, 480));
        assert_eq!(thumbnail_size(320, 240, (0, 1)), (320, 240));
        assert_eq!(thumbnail_size(3840, 1600, (1, 1)), (1280, 534));
    }
}
