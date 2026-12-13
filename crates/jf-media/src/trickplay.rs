//! Trickplay sheets: one video frame every interval, scaled to each requested width and drawn
//! into grids ("sheets") of `tile_width` x `tile_height` frames, one JPEG per sheet, as upstream
//! Jellyfin lays them out. Clients show the frame of the seek position while seeking.
//!
//! The file is decoded once for every width. Frames go straight from the decoder into the sheet
//! buffers (HDR ones tone-mapped first, as the screen grabber does); no frame is written on its
//! own. The job runs in a media worker (see
//! [`crate::worker`]), one at a time, and writes `{width} - {tile_width}x{tile_height}/{n}.jpg`
//! into the directory it is given, which the caller then moves into place.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ffmpeg_next as ffmpeg;
use ffmpeg_next::ffi;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::input::{open_input, within_pixel_limit, MAX_IMAGE_PIXELS};
use crate::probe::ensure_ffmpeg_init;
use crate::screen_grab::{transfer_of, ToneMapper, Transfer};
use crate::worker::WorkerRequest;

/// Largest sheet the worker draws, in pixels.
pub const MAX_SHEET_PIXELS: u64 = 128 * 1024 * 1024;
/// Longest a trickplay job may run: a long film decoded on one thread.
pub const TRICKPLAY_TIMEOUT: Duration = Duration::from_secs(24 * 3600);
/// Most frames one job makes per width, whatever the timestamps claim.
const MAX_FRAMES: u32 = 200_000;

/// What to make.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrickplayParams {
    /// Frame widths, in pixels; each makes its own sheets.
    pub widths: Vec<u32>,
    /// Milliseconds between two frames.
    pub interval_ms: u32,
    /// Frames across a sheet.
    pub tile_width: u32,
    /// Frames down a sheet.
    pub tile_height: u32,
    /// JPEG quality of the sheets, 1–100.
    pub jpeg_quality: u8,
    /// Decode keyframes only: much faster, the frames are the keyframes nearest after each
    /// interval.
    pub keyframes_only: bool,
    /// Decoding threads; 0 lets the decoder choose.
    pub threads: u32,
}

/// The sheets made for one width (upstream `TrickplayInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrickplaySheets {
    /// Width of a frame, in pixels.
    pub width: u32,
    /// Height of a frame, in pixels.
    pub height: u32,
    /// Frames in all sheets together.
    pub thumbnail_count: u32,
    /// Peak bits per second of the sheets when one is fetched per `tile_width * tile_height`
    /// intervals.
    pub bandwidth: u32,
    /// The width of the video's decoded frames, which capped `width` (see [`capped_width`]).
    pub video_width: u32,
}

/// The folder a width's sheets are in, inside an item's trickplay folder (upstream's name).
pub fn sheet_dir_name(width: u32, tile_width: u32, tile_height: u32) -> String {
    format!("{width} - {tile_width}x{tile_height}")
}

/// Jobs one at a time: each decodes a whole file.
fn trickplay_slots() -> &'static Arc<Semaphore> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SLOTS.get_or_init(|| Arc::new(Semaphore::new(1)))
}

/// Makes the sheets of `media` into `out_dir` in a media worker at nice value `nice`, after the
/// jobs already waiting. Dropping the future stops the job (the worker is killed).
pub async fn generate_trickplay(
    media: &Path,
    out_dir: &Path,
    params: TrickplayParams,
    nice: i32,
) -> Result<Vec<TrickplaySheets>, String> {
    if let Some(exe) = crate::worker::worker_executable() {
        let request = WorkerRequest::Trickplay {
            media: media.to_path_buf(),
            out_dir: out_dir.to_path_buf(),
            params,
            nice,
        };
        return crate::worker::run_in_slot(&exe, request, trickplay_slots(), TRICKPLAY_TIMEOUT).await;
    }
    // In-process: the server's own priority stays as it is.
    let permit = trickplay_slots()
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| e.to_string())?;
    let cancel = Arc::new(AtomicBool::new(false));
    let stop_on_drop = StopOnDrop(cancel.clone());
    let (media, out_dir) = (media.to_path_buf(), out_dir.to_path_buf());
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        generate_sync(&media, &out_dir, &params, &cancel)
    })
    .await
    .map_err(|e| e.to_string())?;
    drop(stop_on_drop);
    result
}

/// Sets its flag when dropped, which stops an in-process job.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Lowers (or, with the right, raises) the worker's CPU priority to nice value `nice`.
pub(crate) fn set_priority(nice: i32) {
    #[cfg(unix)]
    {
        // SAFETY: setpriority only reads its arguments.
        let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS as _, 0, nice) };
        if rc != 0 {
            tracing::warn!(nice, error = %std::io::Error::last_os_error(), "could not set the trickplay worker's priority");
        }
    }
    #[cfg(not(unix))]
    let _ = nice;
}

/// The width of the frames made for requested width `width` of a video `video_width` px wide
/// (stored, not displayed): no wider than the video, and even. Upstream's rule, which the server
/// also uses to tell which widths a video has.
pub fn capped_width(width: u32, video_width: Option<u32>) -> u32 {
    (width.min(video_width.unwrap_or(u32::MAX)) & !1).max(2)
}

/// The size of the frames made for requested width `width` of a `src_w`x`src_h` picture with
/// sample aspect ratio `sar`: [`capped_width`] wide, as tall as the displayed aspect ratio
/// makes it, both sides even.
pub fn frame_size(src_w: u32, src_h: u32, sar: (i32, i32), width: u32) -> (u32, u32) {
    let (num, den) = if sar.0 > 0 && sar.1 > 0 { sar } else { (1, 1) };
    let display_w = (f64::from(src_w.max(2)) * f64::from(num) / f64::from(den)).max(2.0);
    let w = capped_width(width, Some(src_w));
    let h = f64::from(w) * f64::from(src_h.max(2)) / display_w;
    let h = (((h / 2.0).round() as u32) * 2).max(2);
    (w, h)
}

/// The MJPEG quantiser for JPEG quality `quality` (100 best .. 1 worst): 2 .. 31.
pub fn jpeg_qscale(quality: u8) -> i32 {
    let q = i32::from(quality.clamp(1, 100));
    ((100 - q) * 29 / 99 + 2).clamp(2, 31)
}

/// Peak bits per second of a sheet of `bytes` holding `tile_width * tile_height` frames
/// `interval_ms` apart (upstream's formula).
pub fn sheet_bandwidth(bytes: u64, tile_width: u32, tile_height: u32, interval_ms: u32) -> u32 {
    let per = u64::from(tile_width) * u64::from(tile_height) * u64::from(interval_ms);
    if per == 0 {
        return 0;
    }
    u32::try_from((bytes * 8 * 1000).div_ceil(per)).unwrap_or(u32::MAX)
}

/// Which frames fill the slots, one slot per interval: each slot gets the first frame at or
/// after its time.
struct Slots {
    interval_ms: i64,
    next: u32,
    max: u32,
}

impl Slots {
    /// How many slots, from the next one on, a frame at `t_ms` fills.
    fn take(&mut self, t_ms: i64) -> u32 {
        if t_ms < 0 {
            return 0;
        }
        let reached = u32::try_from(t_ms / self.interval_ms + 1).unwrap_or(u32::MAX).min(self.max);
        let n = reached.saturating_sub(self.next);
        self.next += n;
        n
    }
}

/// The sheets of one width while they are made.
struct SheetWriter {
    width: u32,
    video_width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    interval_ms: u32,
    dir: PathBuf,
    sheet: ffmpeg::frame::Video,
    in_sheet: u32,
    written: u32,
    frames: u32,
    bandwidth: u32,
    scaler: Option<(ffmpeg::format::Pixel, u32, u32, ffmpeg::software::scaling::Context)>,
    scaled: ffmpeg::frame::Video,
    encoder: ffmpeg::encoder::Video,
    qscale: i32,
}

impl SheetWriter {
    fn new(dir: PathBuf, (width, height): (u32, u32), video_width: u32, params: &TrickplayParams) -> Result<Self, String> {
        let sheet_w = width * params.tile_width;
        let sheet_h = height * params.tile_height;
        if u64::from(sheet_w) * u64::from(sheet_h) > MAX_SHEET_PIXELS {
            return Err(format!("a sheet of {sheet_w}x{sheet_h} px is too large"));
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        let codec = ffmpeg::encoder::find(ffmpeg::codec::Id::MJPEG).ok_or("no MJPEG encoder")?;
        let mut enc = ffmpeg::codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()
            .map_err(|e| e.to_string())?;
        enc.set_width(sheet_w);
        enc.set_height(sheet_h);
        enc.set_format(ffmpeg::format::Pixel::YUVJ420P);
        enc.set_time_base(ffmpeg::Rational::new(1, 25));
        let qscale = jpeg_qscale(params.jpeg_quality);
        // SAFETY: plain fields of the encoder context, set before it is opened.
        unsafe {
            (*enc.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_QSCALE as std::ffi::c_int;
            (*enc.as_mut_ptr()).global_quality = qscale * ffi::FF_QP2LAMBDA as i32;
        }
        let encoder = enc.open_as(codec).map_err(|e| format!("could not open the MJPEG encoder: {e}"))?;
        let mut writer = Self {
            width,
            video_width,
            height,
            tile_width: params.tile_width,
            tile_height: params.tile_height,
            interval_ms: params.interval_ms,
            dir,
            sheet: ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUVJ420P, sheet_w, sheet_h),
            in_sheet: 0,
            written: 0,
            frames: 0,
            bandwidth: 0,
            scaler: None,
            scaled: ffmpeg::frame::Video::empty(),
            encoder,
            qscale,
        };
        writer.clear();
        Ok(writer)
    }

    /// Paints the sheet black.
    fn clear(&mut self) {
        for (plane, value) in [(0, 0u8), (1, 128), (2, 128)] {
            self.sheet.data_mut(plane).fill(value);
        }
    }

    /// Draws `frame` into the next `count` tiles, writing each sheet that fills up.
    fn add(&mut self, frame: &ffmpeg::frame::Video, count: u32) -> Result<(), String> {
        if count == 0 {
            return Ok(());
        }
        let (fmt, w, h) = (frame.format(), frame.width(), frame.height());
        if self.scaler.as_ref().is_none_or(|(f, sw, sh, _)| (*f, *sw, *sh) != (fmt, w, h)) {
            let ctx = ffmpeg::software::scaling::Context::get(
                fmt,
                w,
                h,
                ffmpeg::format::Pixel::YUVJ420P,
                self.width,
                self.height,
                ffmpeg::software::scaling::Flags::BICUBIC,
            )
            .map_err(|e| format!("could not scale {w}x{h} {fmt:?} frames: {e}"))?;
            self.scaler = Some((fmt, w, h, ctx));
        }
        let (_, _, _, scaler) = self.scaler.as_mut().expect("set above");
        scaler.run(frame, &mut self.scaled).map_err(|e| e.to_string())?;
        for _ in 0..count {
            self.draw();
            self.in_sheet += 1;
            self.frames += 1;
            if self.in_sheet == self.tile_width * self.tile_height {
                self.write_sheet()?;
            }
        }
        Ok(())
    }

    /// Copies the scaled frame into the sheet's next tile.
    fn draw(&mut self) {
        let col = self.in_sheet % self.tile_width;
        let row = self.in_sheet / self.tile_width;
        for plane in 0..3 {
            let (w, h) = if plane == 0 {
                (self.width as usize, self.height as usize)
            } else {
                (self.width as usize / 2, self.height as usize / 2)
            };
            let (x, y) = (col as usize * w, row as usize * h);
            let src_stride = self.scaled.stride(plane);
            let dst_stride = self.sheet.stride(plane);
            let src = self.scaled.data(plane);
            let dst = self.sheet.data_mut(plane);
            // Row by row: the planes have different strides.
            for r in 0..h {
                let from = r * src_stride;
                let to = (y + r) * dst_stride + x;
                dst[to..to + w].copy_from_slice(&src[from..from + w]);
            }
        }
    }

    /// Encodes the sheet as `{n}.jpg` and starts a new, black one.
    fn write_sheet(&mut self) -> Result<(), String> {
        self.sheet.set_pts(Some(i64::from(self.written)));
        // SAFETY: a plain field of the frame.
        unsafe {
            (*self.sheet.as_mut_ptr()).quality = self.qscale * ffi::FF_QP2LAMBDA as i32;
        }
        self.encoder.send_frame(&self.sheet).map_err(|e| e.to_string())?;
        let mut packet = ffmpeg::Packet::empty();
        self.encoder
            .receive_packet(&mut packet)
            .map_err(|e| format!("could not encode a sheet: {e}"))?;
        let data = packet.data().ok_or("the encoder returned no data")?;
        let path = self.dir.join(format!("{}.jpg", self.written));
        std::fs::write(&path, data).map_err(|e| format!("could not write {}: {e}", path.display()))?;
        self.bandwidth = self.bandwidth.max(sheet_bandwidth(
            data.len() as u64,
            self.tile_width,
            self.tile_height,
            self.interval_ms,
        ));
        self.written += 1;
        self.in_sheet = 0;
        self.clear();
        Ok(())
    }

    /// Writes the last, partly filled, sheet.
    fn finish(mut self) -> Result<TrickplaySheets, String> {
        if self.in_sheet > 0 {
            self.write_sheet()?;
        }
        Ok(TrickplaySheets {
            width: self.width,
            height: self.height,
            thumbnail_count: self.frames,
            bandwidth: self.bandwidth,
            video_width: self.video_width,
        })
    }
}

/// Opens a decoder for `stream` with `threads` threads (0: the decoder chooses), refusing
/// pictures over [`MAX_IMAGE_PIXELS`], and, for `keyframes_only`, decoding keyframes only.
fn open_decoder(
    stream: &ffmpeg::format::stream::Stream,
    threads: u32,
    keyframes_only: bool,
) -> Result<ffmpeg::decoder::Video, String> {
    let params = stream.parameters();
    // SAFETY: reads two plain fields of the stream's parameters.
    let (w, h) = unsafe { ((*params.as_ptr()).width as i64, (*params.as_ptr()).height as i64) };
    if !within_pixel_limit(w, h) {
        return Err(format!("the video is too large ({w}x{h})"));
    }
    let mut ctx = ffmpeg::codec::context::Context::from_parameters(params).map_err(|e| e.to_string())?;
    ctx.set_threading(ffmpeg::codec::threading::Config {
        kind: ffmpeg::codec::threading::Type::Frame,
        count: threads as usize,
        ..Default::default()
    });
    if keyframes_only {
        // SAFETY: a plain field of the codec context, set before it is opened.
        unsafe { (*ctx.as_mut_ptr()).skip_frame = ffi::AVDiscard::AVDISCARD_NONKEY };
    }
    let codec = ffmpeg::decoder::find(ctx.id()).ok_or("no decoder for the video")?;
    let mut opts = ffmpeg::Dictionary::new();
    opts.set("max_pixels", &MAX_IMAGE_PIXELS.to_string());
    ctx.decoder()
        .open_as_with(codec, opts)
        .and_then(|d| d.video())
        .map_err(|e| format!("could not open the video decoder: {e}"))
}

/// Draws `frame` into the next `count` tiles of every width, starting the writers with the
/// first frame, whose size and aspect ratio set the frames' size, and whose colours whether
/// frames are tone-mapped.
fn add_frame(
    frame: &ffmpeg::frame::Video,
    count: u32,
    (writers, tone_mapper): (&mut Vec<SheetWriter>, &mut Option<ToneMapper>),
    out_dir: &Path,
    params: &TrickplayParams,
    time_base: ffmpeg::Rational,
) -> Result<(), String> {
    if count == 0 {
        return Ok(());
    }
    if writers.is_empty() {
        let sar = frame.aspect_ratio();
        for &width in &params.widths {
            let (w, h) = frame_size(frame.width(), frame.height(), (sar.numerator(), sar.denominator()), width);
            // Widths above the video's all become its own width: one set of sheets is enough.
            if writers.iter().any(|existing| existing.width == w) {
                continue;
            }
            let dir = out_dir.join(sheet_dir_name(w, params.tile_width, params.tile_height));
            writers.push(SheetWriter::new(dir, (w, h), frame.width(), params)?);
        }
        *tone_mapper = hdr_tone_mapper(frame, time_base, writers);
    }
    let mapped = match tone_mapper.as_mut().map(|mapper| mapper.run(frame)) {
        Some(Ok(mapped)) => Some(mapped),
        Some(Err(e)) => {
            tracing::warn!(error = %e, "could not tone-map a trickplay frame; drawing the frames as they are");
            *tone_mapper = None;
            None
        }
        None => None,
    };
    let frame = mapped.as_ref().unwrap_or(frame);
    writers.iter_mut().try_for_each(|writer| writer.add(frame, count))
}

/// A tone mapper to the widest frame size when `first` is HDR and the filters are there.
fn hdr_tone_mapper(
    first: &ffmpeg::frame::Video,
    time_base: ffmpeg::Rational,
    writers: &[SheetWriter],
) -> Option<ToneMapper> {
    if transfer_of(first) == Transfer::Sdr {
        return None;
    }
    let widest = writers.iter().max_by_key(|w| w.width)?;
    ToneMapper::new(first, time_base, (widest.width, widest.height))
        .inspect_err(|e| tracing::warn!(error = %e, "no tone mapping for trickplay frames"))
        .ok()
}

/// Makes the sheets of `media` into `out_dir` (see [`generate_trickplay`]). Stops with an error
/// once `cancel` is set.
pub(crate) fn generate_sync(
    media: &Path,
    out_dir: &Path,
    params: &TrickplayParams,
    cancel: &AtomicBool,
) -> Result<Vec<TrickplaySheets>, String> {
    ensure_ffmpeg_init();
    if params.widths.is_empty() || params.interval_ms == 0 || params.tile_width == 0 || params.tile_height == 0 {
        return Err("nothing to make".into());
    }
    let mut ictx = open_input(media).map_err(|e| format!("could not open the file: {e}"))?;
    let stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .filter(|s| !s.disposition().contains(ffmpeg::format::stream::Disposition::ATTACHED_PIC))
        .ok_or("the file has no video stream")?;
    let index = stream.index();
    let time_base = stream.time_base();
    let start = Some(stream.start_time()).filter(|&t| t != ffi::AV_NOPTS_VALUE).unwrap_or(0);
    let duration_ms = (ictx.duration() > 0).then(|| ictx.duration() / 1000);
    if duration_ms.is_some_and(|d| d < i64::from(params.interval_ms)) {
        return Err("the video is shorter than one interval".into());
    }
    let max = duration_ms
        .map(|d| u32::try_from(d / i64::from(params.interval_ms) + 1).unwrap_or(MAX_FRAMES))
        .unwrap_or(MAX_FRAMES)
        .min(MAX_FRAMES);
    let mut decoder = open_decoder(&stream, params.threads, params.keyframes_only)?;
    let mut slots = Slots { interval_ms: i64::from(params.interval_ms), next: 0, max };
    let mut writers: Vec<SheetWriter> = Vec::new();
    let mut tone_mapper: Option<ToneMapper> = None;
    let mut decoded = ffmpeg::frame::Video::empty();
    let to_ms = |ts: i64| {
        (i128::from(ts - start) * i128::from(time_base.numerator()) * 1000
            / i128::from(time_base.denominator().max(1))) as i64
    };
    let mut add = |decoded: &ffmpeg::frame::Video, slots: &mut Slots| -> Result<(), String> {
        match decoded.timestamp().or(decoded.pts()) {
            Some(ts) => {
                let count = slots.take(to_ms(ts));
                add_frame(decoded, count, (&mut writers, &mut tone_mapper), out_dir, params, time_base)
            }
            None => Ok(()),
        }
    };

    for (packet_stream, packet) in ictx.packets() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        if packet_stream.index() != index || (params.keyframes_only && !packet.is_key()) {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            continue;
        }
        while decoder.receive_frame(&mut decoded).is_ok() {
            add(&decoded, &mut slots)?;
        }
        if slots.next >= slots.max {
            break;
        }
    }
    let _ = decoder.send_eof();
    while decoder.receive_frame(&mut decoded).is_ok() {
        add(&decoded, &mut slots)?;
    }
    drop(add);
    if writers.is_empty() {
        return Err("no frame could be decoded".into());
    }
    writers.into_iter().map(SheetWriter::finish).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_keep_the_display_aspect_and_even_sides() {
        assert_eq!(frame_size(1920, 1080, (1, 1), 320), (320, 180));
        // Anamorphic NTSC widescreen.
        assert_eq!(frame_size(720, 480, (32, 27), 320), (320, 180));
        // Never wider than the video is stored, as upstream (an anamorphic one too).
        assert_eq!(frame_size(640, 360, (0, 1), 1280), (640, 360));
        assert_eq!(frame_size(720, 480, (32, 27), 1280), (720, 406));
        assert_eq!(capped_width(1280, Some(721)), 720);
        assert_eq!(capped_width(321, None), 320);
        assert_eq!(frame_size(1440, 1080, (4, 3), 320), (320, 180));
        // Portrait, odd results rounded to even.
        assert_eq!(frame_size(1080, 1920, (1, 1), 320), (320, 568));
        assert_eq!(frame_size(321, 241, (1, 1), 1000), (320, 240));
    }

    #[test]
    fn quality_maps_to_qscale() {
        assert_eq!(jpeg_qscale(100), 2);
        assert_eq!(jpeg_qscale(90), 4);
        assert_eq!(jpeg_qscale(1), 31);
        assert_eq!(jpeg_qscale(0), 31);
    }

    #[test]
    fn bandwidth_is_bits_per_second_of_a_sheet() {
        // 100 KB per 100 frames of 10 s: 800 kbit per 1000 s.
        assert_eq!(sheet_bandwidth(100_000, 10, 10, 10_000), 800);
        assert_eq!(sheet_bandwidth(1, 10, 10, 10_000), 1);
        assert_eq!(sheet_bandwidth(1, 0, 10, 10_000), 0);
    }

    #[test]
    fn each_slot_takes_the_first_frame_at_or_after_its_time() {
        let mut slots = Slots { interval_ms: 10_000, next: 0, max: 100 };
        assert_eq!(slots.take(-5), 0);
        assert_eq!(slots.take(40), 1);
        assert_eq!(slots.take(9_999), 0);
        assert_eq!(slots.take(10_000), 1);
        // Keyframes 25 s apart fill the slots they passed.
        assert_eq!(slots.take(35_000), 2);
        assert_eq!(slots.take(35_100), 0);
        // Never past `max`, however far a timestamp jumps.
        assert_eq!(slots.take(i64::MAX), 96);
        assert_eq!(slots.next, 100);
    }

    #[test]
    fn a_cancelled_job_stops() {
        let cancel = AtomicBool::new(true);
        let dir = std::env::temp_dir().join(format!("jf-tp-cancel-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mkv");
        let status = std::process::Command::new(if Path::new("/opt/homebrew/bin/ffmpeg").exists() {
            "/opt/homebrew/bin/ffmpeg"
        } else {
            "ffmpeg"
        })
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=duration=12:size=160x120:rate=5"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
        .arg(&clip)
        .status()
        .unwrap();
        assert!(status.success());
        let params = TrickplayParams {
            widths: vec![160],
            interval_ms: 1_000,
            tile_width: 2,
            tile_height: 2,
            jpeg_quality: 90,
            keyframes_only: false,
            threads: 1,
        };
        assert_eq!(generate_sync(&clip, &dir.join("out"), &params, &cancel), Err("cancelled".into()));
        // In-process, as with `media_isolation = in-process`: 12 frames, 3 sheets.
        let sheets = generate_sync(&clip, &dir.join("out"), &params, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            sheets,
            [TrickplaySheets { width: 160, height: 120, thumbnail_count: 12, bandwidth: sheets[0].bandwidth, video_width: 160 }]
        );
        assert!(dir.join("out/160 - 2x2/2.jpg").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
