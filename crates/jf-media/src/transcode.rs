use std::collections::HashMap;
use std::ffi::{c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use ffmpeg_next as ffmpeg;
use ffmpeg_next::ffi;
use ffmpeg_next::packet::Mut as PacketMut;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, Mutex, Semaphore};
use tracing::{error, info, warn};

use crate::probe::ensure_ffmpeg_init;

/// Bounds concurrent FFmpeg image decode/scale/thumbnail jobs to avoid >1 GB RAM
/// spikes when a library grid loads dozens of uncached posters simultaneously.
fn image_job_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(2)))
}

/// Bounds concurrent FFmpeg video transcode jobs (fMP4 / HLS).
fn transcode_job_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(4)))
}

#[derive(Debug, Error)]
pub enum TranscodeError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ffmpeg error: {0}")]
    Ffmpeg(String),
    #[error("transcode session not found")]
    SessionNotFound,
    #[error("timed out waiting for HLS playlist")]
    PlaylistTimeout,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HwAccel {
    #[default]
    None,
    VideoToolbox,
    Vaapi,
    Nvenc,
    Qsv,
}

impl HwAccel {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "videotoolbox" | "vt" => Self::VideoToolbox,
            "vaapi" => Self::Vaapi,
            "nvenc" | "cuda" => Self::Nvenc,
            "qsv" => Self::Qsv,
            _ => Self::None,
        }
    }

    pub fn video_encoder(self) -> &'static str {
        match self {
            Self::None => "libx264",
            Self::VideoToolbox => "h264_videotoolbox",
            Self::Vaapi => "h264_vaapi",
            Self::Nvenc => "h264_nvenc",
            Self::Qsv => "h264_qsv",
        }
    }
}

#[derive(Debug, Clone)]
pub struct HlsParams {
    pub video_bitrate: u32,
    pub audio_bitrate: u32,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub hwaccel: HwAccel,
    pub segment_seconds: u32,
    pub start_time_secs: Option<f64>,
    pub audio_stream_index: Option<usize>,
}

impl Default for HlsParams {
    fn default() -> Self {
        Self {
            video_bitrate: 4_000_000,
            audio_bitrate: 192_000,
            max_width: None,
            max_height: Some(1080),
            hwaccel: HwAccel::None,
            segment_seconds: 4,
            start_time_secs: None,
            audio_stream_index: None,
        }
    }
}

struct ActiveTranscode {
    dir: PathBuf,
    cancel: Arc<AtomicBool>,
    owner_user_id: String,
    last_accessed: Instant,
}

/// Validates that `play_session_id` is a safe single-segment identifier
/// (alphanumeric, `-`, or `_`, max 64 chars) so it can never traverse outside `base_dir`.
pub fn is_valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Validates that an HLS asset filename is a safe single path component.
pub fn is_valid_hls_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

#[derive(Clone)]
pub struct TranscodeManager {
    base_dir: PathBuf,
    default_hwaccel: HwAccel,
    sessions: Arc<Mutex<HashMap<String, ActiveTranscode>>>,
}

impl TranscodeManager {
    pub fn new(base_dir: PathBuf, default_hwaccel: HwAccel) -> Self {
        let _ = std::fs::create_dir_all(&base_dir);
        Self {
            base_dir,
            default_hwaccel,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn default_hwaccel(&self) -> HwAccel {
        self.default_hwaccel
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Cancels and removes HLS sessions idle longer than `max_idle`.
    pub async fn reap_idle_sessions(&self, max_idle: Duration) -> usize {
        let now = Instant::now();
        let mut sessions = self.sessions.lock().await;
        let stale: Vec<String> = sessions
            .iter()
            .filter(|(_, a)| now.duration_since(a.last_accessed) > max_idle)
            .map(|(k, _)| k.clone())
            .collect();
        let count = stale.len();
        for key in stale {
            if let Some(active) = sessions.remove(&key) {
                active.cancel.store(true, Ordering::SeqCst);
                let _ = std::fs::remove_dir_all(&active.dir);
            }
        }
        count
    }

    pub async fn touch_session(&self, play_session_id: &str) {
        let mut sessions = self.sessions.lock().await;
        if let Some(active) = sessions.get_mut(play_session_id) {
            active.last_accessed = Instant::now();
        }
    }

    pub async fn ensure_hls_session_for_user(
        &self,
        play_session_id: &str,
        owner_user_id: &str,
        input_path: &Path,
        params: &HlsParams,
    ) -> Result<PathBuf, TranscodeError> {
        if !is_valid_session_id(play_session_id) {
            return Err(TranscodeError::SessionNotFound);
        }
        let _ = self.reap_idle_sessions(Duration::from_secs(600)).await;
        let session_dir = self.base_dir.join(play_session_id);
        let playlist_path = session_dir.join("main.m3u8");

        let cancel = {
            let mut sessions = self.sessions.lock().await;
            if let Some(existing) = sessions.get_mut(play_session_id) {
                existing.last_accessed = Instant::now();
                if playlist_path.exists() {
                    return Ok(session_dir);
                }
                existing.cancel.store(true, Ordering::SeqCst);
            }
            std::fs::create_dir_all(&session_dir)?;
            let cancel = Arc::new(AtomicBool::new(false));
            sessions.insert(
                play_session_id.to_string(),
                ActiveTranscode {
                    dir: session_dir.clone(),
                    cancel: cancel.clone(),
                    owner_user_id: owner_user_id.to_string(),
                    last_accessed: Instant::now(),
                },
            );
            cancel
        };

        let permit = transcode_job_semaphore().clone().acquire_owned().await.ok();
        let in_path = input_path.to_path_buf();
        let out_dir = session_dir.clone();
        let hls_params = params.clone();
        let sid = play_session_id.to_string();
        info!(session = %sid, hwaccel = ?hls_params.hwaccel, "starting native libav HLS transcode");

        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if let Err(e) = run_hls_transcode_sync(&in_path, &out_dir, &hls_params, &cancel) {
                error!(session = %sid, error = %e, "native libav HLS transcode failed");
            }
        });

        for _ in 0..80 {
            if playlist_path.exists() {
                return Ok(session_dir);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        Err(TranscodeError::PlaylistTimeout)
    }

    pub async fn ensure_hls_session(
        &self,
        play_session_id: &str,
        input_path: &Path,
        params: &HlsParams,
    ) -> Result<PathBuf, TranscodeError> {
        self.ensure_hls_session_for_user(play_session_id, "", input_path, params)
            .await
    }

    pub async fn is_session_accessible(
        &self,
        play_session_id: &str,
        user_id: &str,
        is_admin: bool,
    ) -> bool {
        if is_admin {
            return true;
        }
        let sessions = self.sessions.lock().await;
        match sessions.get(play_session_id) {
            Some(active) => active.owner_user_id.is_empty() || active.owner_user_id == user_id,
            None => true,
        }
    }

    pub async fn stop_session_for_user(
        &self,
        play_session_id: &str,
        user_id: &str,
        is_admin: bool,
    ) -> Result<bool, TranscodeError> {
        if !is_valid_session_id(play_session_id) {
            return Ok(false);
        }
        let mut sessions = self.sessions.lock().await;
        if let Some(active) = sessions.get(play_session_id)
            && !is_admin
            && !active.owner_user_id.is_empty()
            && active.owner_user_id != user_id
        {
            return Err(TranscodeError::SessionNotFound);
        }
        if let Some(active) = sessions.remove(play_session_id) {
            active.cancel.store(true, Ordering::SeqCst);
            let _ = std::fs::remove_dir_all(&active.dir);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn session_file_path(&self, play_session_id: &str, filename: &str) -> Option<PathBuf> {
        if !is_valid_session_id(play_session_id) || !is_valid_hls_filename(filename) {
            return None;
        }
        Some(self.base_dir.join(play_session_id).join(filename))
    }

    pub async fn stop_session(&self, play_session_id: &str) -> bool {
        if !is_valid_session_id(play_session_id) {
            return false;
        }
        let mut sessions = self.sessions.lock().await;
        if let Some(active) = sessions.remove(play_session_id) {
            active.cancel.store(true, Ordering::SeqCst);
            let _ = std::fs::remove_dir_all(&active.dir);
            true
        } else {
            false
        }
    }

    pub async fn cleanup_all(&self) -> usize {
        let mut sessions = self.sessions.lock().await;
        let count = sessions.len();
        for (_, active) in sessions.drain() {
            active.cancel.store(true, Ordering::SeqCst);
            let _ = std::fs::remove_dir_all(&active.dir);
        }
        count
    }
}

pub fn build_master_playlist(
    item_id: &str,
    play_session_id: &str,
    bandwidth: u32,
    width: u32,
    height: u32,
) -> String {
    format!(
        "#EXTM3U\n\
         #EXT-X-VERSION:3\n\
         #EXT-X-STREAM-INF:BANDWIDTH={bandwidth},RESOLUTION={width}x{height},CODECS=\"avc1.640028,mp4a.40.2\"\n\
         /Videos/{item_id}/hls/{play_session_id}/main.m3u8\n"
    )
}

pub fn start_fmp4_stream(
    input_path: &Path,
    copy_video: bool,
    hwaccel: HwAccel,
    start_secs: Option<f64>,
    max_height: Option<u32>,
    video_bitrate: Option<u32>,
    audio_stream_index: Option<usize>,
) -> mpsc::Receiver<Result<Bytes, std::io::Error>> {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    let in_path = input_path.to_path_buf();

    tokio::spawn(async move {
        let permit = match transcode_job_semaphore().clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => return,
        };
        let _ = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if let Err(e) = run_fmp4_stream_sync(
                &in_path,
                copy_video,
                hwaccel,
                start_secs,
                max_height,
                video_bitrate,
                audio_stream_index,
                tx.clone(),
            ) {
                warn!(error = %e, "native libav fMP4 stream ended with error");
                let _ = tx.blocking_send(Err(std::io::Error::other(e.to_string())));
            }
        })
        .await;
    });

    rx
}

pub async fn extract_thumbnail_jpeg(media_path: &Path, output_path: &Path) -> bool {
    let _permit = match image_job_semaphore().clone().acquire_owned().await {
        Ok(p) => p,
        Err(_) => return false,
    };
    let in_path = media_path.to_path_buf();
    let out_path = output_path.to_path_buf();
    tokio::task::spawn_blocking(move || extract_thumbnail_sync(&in_path, &out_path))
        .await
        .unwrap_or(false)
}

fn extract_thumbnail_sync(media_path: &Path, output_path: &Path) -> bool {
    ensure_ffmpeg_init();
    if let Some(parent) = output_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(mut ictx) = ffmpeg::format::input(media_path) else {
        return false;
    };
    let Some(video_stream) = ictx.streams().best(ffmpeg::media::Type::Video) else {
        return false;
    };
    let video_idx = video_stream.index();
    let params = video_stream.parameters();

    if ictx.duration() > 20_000_000 {
        let _ = ictx.seek(15_000_000, ..15_000_000);
    }

    let Ok(dec_ctx) = ffmpeg::codec::context::Context::from_parameters(params) else {
        return false;
    };
    let Ok(mut decoder) = dec_ctx.decoder().video() else {
        return false;
    };

    let mut decoded = ffmpeg::frame::Video::empty();
    let mut got_frame = false;
    for (stream, packet) in ictx.packets() {
        if stream.index() != video_idx {
            continue;
        }
        if decoder.send_packet(&packet).is_ok() && decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
            break;
        }
    }
    if !got_frame {
        let _ = decoder.send_eof();
        got_frame = decoder.receive_frame(&mut decoded).is_ok();
    }
    if !got_frame || decoded.width() == 0 || decoded.height() == 0 {
        return false;
    }

    let src_w = decoded.width();
    let src_h = decoded.height();
    let dst_w = src_w.min(640) & !1;
    let dst_h = (((src_h as u64 * dst_w as u64) / src_w.max(1) as u64) as u32).max(2) & !1;

    let Ok(mut scaler) = ffmpeg::software::scaling::Context::get(
        decoded.format(),
        src_w,
        src_h,
        ffmpeg::format::Pixel::YUVJ420P,
        dst_w,
        dst_h,
        ffmpeg::software::scaling::Flags::BILINEAR,
    ) else {
        return false;
    };

    let mut scaled = ffmpeg::frame::Video::empty();
    if scaler.run(&decoded, &mut scaled).is_err() {
        return false;
    }
    scaled.set_pts(Some(0));

    let Some(mjpeg_codec) = ffmpeg::encoder::find(ffmpeg::codec::Id::MJPEG) else {
        return false;
    };
    let enc_ctx = ffmpeg::codec::context::Context::new_with_codec(mjpeg_codec);
    let Ok(mut enc_video) = enc_ctx.encoder().video() else {
        return false;
    };
    enc_video.set_width(dst_w);
    enc_video.set_height(dst_h);
    enc_video.set_format(ffmpeg::format::Pixel::YUVJ420P);
    enc_video.set_time_base(ffmpeg::Rational::new(1, 25));

    let Ok(mut encoder) = enc_video.open_as(mjpeg_codec) else {
        return false;
    };
    if encoder.send_frame(&scaled).is_err() {
        return false;
    }
    let _ = encoder.send_eof();

    let mut jpeg_pkt = ffmpeg::Packet::empty();
    if encoder.receive_packet(&mut jpeg_pkt).is_ok()
        && let Some(data) = jpeg_pkt.data()
    {
        return std::fs::write(output_path, data).is_ok();
    }
    false
}

/// Computes proportional downscaled dimensions to fit within `(max_width, max_height)` without
/// ever upscaling. Returns `None` if the source image already fits within the requested bounds.
pub fn compute_image_resize_dimensions(
    src_w: u32,
    src_h: u32,
    max_width: Option<u32>,
    max_height: Option<u32>,
) -> Option<(u32, u32)> {
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let scale_w = max_width
        .filter(|&mw| mw > 0 && src_w > mw)
        .map(|mw| mw as f64 / src_w as f64)
        .unwrap_or(1.0);
    let scale_h = max_height
        .filter(|&mh| mh > 0 && src_h > mh)
        .map(|mh| mh as f64 / src_h as f64)
        .unwrap_or(1.0);
    let scale = scale_w.min(scale_h);
    if scale >= 1.0 {
        return None;
    }
    let dst_w = (((src_w as f64 * scale).round() as u32) & !1).max(2);
    let dst_h = (((src_h as f64 * scale).round() as u32) & !1).max(2);
    if dst_w >= src_w && dst_h >= src_h {
        return None;
    }
    Some((dst_w, dst_h))
}

/// Downscales an image at `src_path` natively via libavcodec + libswscale (LANCZOS) into a JPEG
/// cached at `dst_path`. Returns `Some(jpeg_bytes)` when downscaled, or `None` if the image is
/// already within bounds or cannot be decoded.
pub async fn resize_image_jpeg(
    src_path: &Path,
    dst_path: &Path,
    max_width: Option<u32>,
    max_height: Option<u32>,
    quality: Option<u8>,
) -> Option<Vec<u8>> {
    let _permit = image_job_semaphore().clone().acquire_owned().await.ok()?;
    let src = src_path.to_path_buf();
    let dst = dst_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        resize_image_jpeg_sync(&src, &dst, max_width, max_height, quality)
    })
    .await
    .ok()
    .flatten()
}

fn resize_image_jpeg_sync(
    src_path: &Path,
    dst_path: &Path,
    max_width: Option<u32>,
    max_height: Option<u32>,
    quality: Option<u8>,
) -> Option<Vec<u8>> {
    ensure_ffmpeg_init();
    let mut ictx = ffmpeg::format::input(src_path).ok()?;
    let stream = ictx.streams().best(ffmpeg::media::Type::Video)?;
    let stream_idx = stream.index();
    let ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters()).ok()?;
    let mut decoder = ctx.decoder().video().ok()?;

    let mut decoded = ffmpeg::frame::Video::empty();
    let mut got_frame = false;
    for (s, pkt) in ictx.packets() {
        if s.index() != stream_idx {
            continue;
        }
        if decoder.send_packet(&pkt).is_ok() && decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
            break;
        }
    }
    if !got_frame {
        let _ = decoder.send_eof();
        if decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
        }
    }
    if !got_frame {
        return None;
    }

    let src_w = decoded.width();
    let src_h = decoded.height();
    let (dst_w, dst_h) = compute_image_resize_dimensions(src_w, src_h, max_width, max_height)?;

    let mut scaler = ffmpeg::software::scaling::Context::get(
        decoded.format(),
        src_w,
        src_h,
        ffmpeg::format::Pixel::YUVJ420P,
        dst_w,
        dst_h,
        ffmpeg::software::scaling::Flags::LANCZOS,
    )
    .ok()?;

    let mut scaled = ffmpeg::frame::Video::empty();
    scaler.run(&decoded, &mut scaled).ok()?;
    scaled.set_pts(Some(0));

    let q_pct = quality.unwrap_or(90).clamp(10, 100);
    // Map JPEG quality (100=best..10=lowest) to FFmpeg MJPEG qscale (2..=20)
    let qscale = ((100 - q_pct) as i32 * 18 / 90 + 2).clamp(2, 20);
    unsafe {
        (*scaled.as_mut_ptr()).quality = qscale * ffi::FF_QP2LAMBDA as i32;
    }

    let mjpeg_codec = ffmpeg::encoder::find(ffmpeg::codec::Id::MJPEG)?;
    let enc_ctx = ffmpeg::codec::context::Context::new_with_codec(mjpeg_codec);
    let mut enc_video = enc_ctx.encoder().video().ok()?;
    enc_video.set_width(dst_w);
    enc_video.set_height(dst_h);
    enc_video.set_format(ffmpeg::format::Pixel::YUVJ420P);
    enc_video.set_time_base(ffmpeg::Rational::new(1, 25));
    unsafe {
        (*enc_video.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_QSCALE as c_int;
        (*enc_video.as_mut_ptr()).global_quality = qscale * ffi::FF_QP2LAMBDA as i32;
    }

    let mut encoder = enc_video.open_as(mjpeg_codec).ok()?;
    encoder.send_frame(&scaled).ok()?;
    let _ = encoder.send_eof();

    let mut jpeg_pkt = ffmpeg::Packet::empty();
    if encoder.receive_packet(&mut jpeg_pkt).is_ok()
        && let Some(data) = jpeg_pkt.data()
    {
        let out = data.to_vec();
        if let Some(parent) = dst_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp_path = dst_path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4().simple()));
        if std::fs::write(&tmp_path, &out).is_ok() {
            let _ = std::fs::rename(&tmp_path, dst_path);
        }
        return Some(out);
    }
    None
}

struct StreamSink {
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
    closed: bool,
}

unsafe extern "C" fn avio_write_packet(
    opaque: *mut c_void,
    buf: *const u8,
    buf_size: c_int,
) -> c_int {
    if opaque.is_null() || buf.is_null() || buf_size <= 0 {
        return 0;
    }
    let sink = unsafe { &mut *(opaque as *mut StreamSink) };
    if sink.closed {
        return ffi::AVERROR_EOF;
    }
    let slice = unsafe { std::slice::from_raw_parts(buf, buf_size as usize) };
    match sink.tx.blocking_send(Ok(Bytes::copy_from_slice(slice))) {
        Ok(()) => buf_size,
        Err(_) => {
            sink.closed = true;
            ffi::AVERROR_EOF
        }
    }
}

struct AudioTranscoder {
    decoder: ffmpeg::decoder::Audio,
    encoder: ffmpeg::encoder::Audio,
    swr: *mut ffi::SwrContext,
    fifo: *mut ffi::AVAudioFifo,
    decoded: ffmpeg::frame::Audio,
    resampled: *mut ffi::AVFrame,
    resampled_cap: c_int,
    enc_frame: ffmpeg::frame::Audio,
    out_pkt: ffmpeg::Packet,
    next_pts: i64,
    frame_size: usize,
}

impl Drop for AudioTranscoder {
    fn drop(&mut self) {
        unsafe {
            if !self.resampled.is_null() {
                ffi::av_frame_free(&mut self.resampled);
            }
            if !self.swr.is_null() {
                ffi::swr_free(&mut self.swr);
            }
            if !self.fifo.is_null() {
                ffi::av_audio_fifo_free(self.fifo);
            }
        }
    }
}

impl AudioTranscoder {
    fn new(in_params: ffmpeg::codec::Parameters, bitrate: usize) -> Result<Self, TranscodeError> {
        let dec_ctx = ffmpeg::codec::context::Context::from_parameters(in_params)
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        let decoder = dec_ctx
            .decoder()
            .audio()
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

        let aac_codec = ffmpeg::encoder::find(ffmpeg::codec::Id::AAC)
            .ok_or_else(|| TranscodeError::Ffmpeg("AAC encoder not found".to_string()))?;
        let enc_ctx = ffmpeg::codec::context::Context::new_with_codec(aac_codec);
        let mut enc_audio = enc_ctx
            .encoder()
            .audio()
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

        let out_rate = 48_000i32;
        enc_audio.set_rate(out_rate);
        enc_audio.set_channel_layout(ffmpeg::ChannelLayout::STEREO);
        enc_audio.set_format(ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar));
        enc_audio.set_bit_rate(bitrate);
        enc_audio.set_time_base(ffmpeg::Rational::new(1, out_rate));
        unsafe {
            (*enc_audio.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
        }

        let encoder = enc_audio
            .open_as(aac_codec)
            .map_err(|e| TranscodeError::Ffmpeg(format!("open AAC encoder: {e}")))?;

        let frame_size = encoder.frame_size().max(1024) as usize;
        let (swr, fifo) = unsafe {
            let dec_ptr = decoder.as_ptr();
            let enc_ptr = encoder.as_ptr();
            let mut swr_ptr: *mut ffi::SwrContext = ptr::null_mut();
            let ret = ffi::swr_alloc_set_opts2(
                &mut swr_ptr,
                &(*enc_ptr).ch_layout,
                (*enc_ptr).sample_fmt,
                (*enc_ptr).sample_rate,
                &(*dec_ptr).ch_layout,
                (*dec_ptr).sample_fmt,
                (*dec_ptr).sample_rate,
                0,
                ptr::null_mut(),
            );
            if ret < 0 || swr_ptr.is_null() {
                return Err(TranscodeError::Ffmpeg("swr_alloc_set_opts2 failed".into()));
            }
            if ffi::swr_init(swr_ptr) < 0 {
                ffi::swr_free(&mut swr_ptr);
                return Err(TranscodeError::Ffmpeg("swr_init failed".into()));
            }
            let fifo_ptr = ffi::av_audio_fifo_alloc(
                ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP,
                2,
                frame_size as c_int * 2,
            );
            if fifo_ptr.is_null() {
                ffi::swr_free(&mut swr_ptr);
                return Err(TranscodeError::Ffmpeg("av_audio_fifo_alloc failed".into()));
            }
            (swr_ptr, fifo_ptr)
        };

        let mut enc_frame = ffmpeg::frame::Audio::new(
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
            frame_size,
            ffmpeg::ChannelLayout::STEREO,
        );
        enc_frame.set_rate(48_000);

        Ok(Self {
            decoder,
            encoder,
            swr,
            fifo,
            decoded: ffmpeg::frame::Audio::empty(),
            resampled: ptr::null_mut(),
            resampled_cap: 0,
            enc_frame,
            out_pkt: ffmpeg::Packet::empty(),
            next_pts: 0,
            frame_size,
        })
    }

    fn process_packet(
        &mut self,
        pkt: Option<&ffmpeg::Packet>,
        mut on_encoded: impl FnMut(&mut ffmpeg::Packet) -> Result<(), TranscodeError>,
    ) -> Result<(), TranscodeError> {
        if let Some(p) = pkt {
            if self.decoder.send_packet(p).is_err() {
                return Ok(());
            }
        } else {
            let _ = self.decoder.send_eof();
        }

        while self.decoder.receive_frame(&mut self.decoded).is_ok() {
            self.resample_and_queue()?;
            self.drain_fifo(false, &mut on_encoded)?;
        }

        if pkt.is_none() {
            self.drain_fifo(true, &mut on_encoded)?;
            let _ = self.encoder.send_eof();
            while self.encoder.receive_packet(&mut self.out_pkt).is_ok() {
                let res = on_encoded(&mut self.out_pkt);
                unsafe {
                    ffi::av_packet_unref(self.out_pkt.as_mut_ptr());
                }
                res?;
            }
        }
        Ok(())
    }

    fn resample_and_queue(&mut self) -> Result<(), TranscodeError> {
        unsafe {
            let in_ptr = self.decoded.as_ptr();
            let in_samples = (*in_ptr).nb_samples;
            if in_samples <= 0 {
                return Ok(());
            }
            let out_samples = ffi::swr_get_out_samples(self.swr, in_samples).max(in_samples);
            if self.resampled.is_null() || out_samples > self.resampled_cap {
                if !self.resampled.is_null() {
                    ffi::av_frame_free(&mut self.resampled);
                }
                let out_frame = ffi::av_frame_alloc();
                if out_frame.is_null() {
                    return Err(TranscodeError::Ffmpeg("av_frame_alloc failed".into()));
                }
                (*out_frame).format = ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP as c_int;
                (*out_frame).sample_rate = 48_000;
                (*out_frame).nb_samples = out_samples;
                ffi::av_channel_layout_default(&mut (*out_frame).ch_layout, 2);

                if ffi::av_frame_get_buffer(out_frame, 0) < 0 {
                    let mut tmp = out_frame;
                    ffi::av_frame_free(&mut tmp);
                    return Err(TranscodeError::Ffmpeg("av_frame_get_buffer failed".into()));
                }
                self.resampled = out_frame;
                self.resampled_cap = out_samples;
            } else {
                ffi::av_frame_make_writable(self.resampled);
            }

            let converted = ffi::swr_convert(
                self.swr,
                (*self.resampled).data.as_mut_ptr(),
                self.resampled_cap,
                (*in_ptr).data.as_ptr() as *mut *const u8,
                in_samples,
            );
            if converted > 0 {
                let new_size = ffi::av_audio_fifo_size(self.fifo) + converted;
                if ffi::av_audio_fifo_realloc(self.fifo, new_size) >= 0 {
                    ffi::av_audio_fifo_write(
                        self.fifo,
                        (*self.resampled).data.as_mut_ptr() as *mut *mut c_void,
                        converted,
                    );
                }
            }
        }
        Ok(())
    }

    fn drain_fifo(
        &mut self,
        flush: bool,
        on_encoded: &mut impl FnMut(&mut ffmpeg::Packet) -> Result<(), TranscodeError>,
    ) -> Result<(), TranscodeError> {
        loop {
            let avail = unsafe { ffi::av_audio_fifo_size(self.fifo) } as usize;
            if (!flush && avail < self.frame_size) || avail == 0 {
                break;
            }
            let take = avail.min(self.frame_size);
            unsafe {
                let fptr = self.enc_frame.as_mut_ptr();
                ffi::av_frame_make_writable(fptr);
                (*fptr).nb_samples = take as c_int;
                (*fptr).pts = self.next_pts;
                ffi::av_audio_fifo_read(
                    self.fifo,
                    (*fptr).data.as_mut_ptr() as *mut *mut c_void,
                    take as c_int,
                );
            }
            self.next_pts += take as i64;

            if self.encoder.send_frame(&self.enc_frame).is_ok() {
                while self.encoder.receive_packet(&mut self.out_pkt).is_ok() {
                    let res = on_encoded(&mut self.out_pkt);
                    unsafe {
                        ffi::av_packet_unref(self.out_pkt.as_mut_ptr());
                    }
                    res?;
                }
            }
        }
        Ok(())
    }
}

struct VideoTranscoder {
    decoder: ffmpeg::decoder::Video,
    encoder: ffmpeg::encoder::Video,
    scaler: Option<ffmpeg::software::scaling::Context>,
    decoded: ffmpeg::frame::Video,
    scaled: ffmpeg::frame::Video,
    out_pkt: ffmpeg::Packet,
    dst_w: u32,
    dst_h: u32,
    next_pts: i64,
}

/// Computes square-pixel (SAR 1:1) output dimensions that preserve the source's true
/// display aspect ratio (DAR = coded_w/coded_h * sar_num/sar_den) when scaling to `max_height`.
pub fn compute_scaled_dimensions(
    src_w: u32,
    src_h: u32,
    sar: ffmpeg::Rational,
    max_height: Option<u32>,
) -> (u32, u32) {
    let src_w = src_w.max(2);
    let src_h = src_h.max(2);
    let (sar_num, sar_den) = if sar.numerator() > 0 && sar.denominator() > 0 {
        (sar.numerator() as u128, sar.denominator() as u128)
    } else {
        (1u128, 1u128)
    };

    let dst_h = match max_height {
        Some(mh) if src_h > mh => (mh & !1).max(2),
        _ => (src_h & !1).max(2),
    };
    let numer = src_w as u128 * sar_num * dst_h as u128;
    let denom = src_h as u128 * sar_den;
    let raw_w = ((numer + denom / 2) / denom) as u32;
    let dst_w = ((raw_w + 1) & !1).max(2);
    (dst_w, dst_h)
}

impl VideoTranscoder {
    fn open_h264_encoder(
        codec_name: &str,
        dst_w: u32,
        dst_h: u32,
        fps: ffmpeg::Rational,
        bitrate: usize,
    ) -> Result<ffmpeg::encoder::Video, TranscodeError> {
        let codec = ffmpeg::encoder::find_by_name(codec_name)
            .or_else(|| ffmpeg::encoder::find(ffmpeg::codec::Id::H264))
            .ok_or_else(|| TranscodeError::Ffmpeg(format!("encoder {codec_name} not found")))?;

        let enc_ctx = ffmpeg::codec::context::Context::new_with_codec(codec);
        let mut enc_v = enc_ctx
            .encoder()
            .video()
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        enc_v.set_width(dst_w);
        enc_v.set_height(dst_h);
        enc_v.set_aspect_ratio(ffmpeg::Rational::new(1, 1));
        enc_v.set_format(ffmpeg::format::Pixel::YUV420P);
        enc_v.set_bit_rate(bitrate);
        enc_v.set_time_base(fps.invert());
        enc_v.set_frame_rate(Some(fps));
        enc_v.set_gop((fps.numerator() / fps.denominator().max(1)).clamp(24, 60) as u32 * 2);
        unsafe {
            (*enc_v.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
        }

        let threads = std::thread::available_parallelism()
            .map(|n| n.get().min(8))
            .unwrap_or(4);
        let mut opts = ffmpeg::Dictionary::new();
        if codec.name() == "libx264" {
            let preset = if dst_h > 1080 { "superfast" } else { "veryfast" };
            opts.set("preset", preset);
            opts.set("tune", "zerolatency");
            opts.set("threads", &threads.to_string());
        } else if codec.name() == "h264_videotoolbox" {
            opts.set("allow_sw", "1");
            opts.set("realtime", "1");
        }

        enc_v
            .open_as_with(codec, opts)
            .map_err(|e| TranscodeError::Ffmpeg(format!("open {} encoder: {e}", codec.name())))
    }

    fn new(
        in_params: ffmpeg::codec::Parameters,
        in_fps: ffmpeg::Rational,
        stream_sar: ffmpeg::Rational,
        hwaccel: HwAccel,
        max_height: Option<u32>,
        bitrate: usize,
    ) -> Result<Self, TranscodeError> {
        let mut dec_ctx = ffmpeg::codec::context::Context::from_parameters(in_params)
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        let dec_threads = std::thread::available_parallelism()
            .map(|n| n.get().min(8) as c_int)
            .unwrap_or(4);
        unsafe {
            (*dec_ctx.as_mut_ptr()).thread_count = dec_threads;
        }
        let decoder = dec_ctx
            .decoder()
            .video()
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

        let effective_sar = if stream_sar.numerator() > 0 && stream_sar.denominator() > 0 {
            stream_sar
        } else {
            decoder.aspect_ratio()
        };
        let (dst_w, dst_h) =
            compute_scaled_dimensions(decoder.width(), decoder.height(), effective_sar, max_height);

        let fps = if in_fps.numerator() > 0 && in_fps.denominator() > 0 {
            in_fps
        } else {
            ffmpeg::Rational::new(24, 1)
        };

        let primary = hwaccel.video_encoder();
        let encoder = match Self::open_h264_encoder(primary, dst_w, dst_h, fps, bitrate) {
            Ok(enc) => enc,
            Err(err) if primary != "libx264" => {
                warn!(encoder = primary, error = %err, "hardware encoder unavailable, falling back to libx264");
                Self::open_h264_encoder("libx264", dst_w, dst_h, fps, bitrate)?
            }
            Err(err) => return Err(err),
        };

        Ok(Self {
            decoder,
            encoder,
            scaler: None,
            decoded: ffmpeg::frame::Video::empty(),
            scaled: ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUV420P, dst_w, dst_h),
            out_pkt: ffmpeg::Packet::empty(),
            dst_w,
            dst_h,
            next_pts: 0,
        })
    }

    fn process_packet(
        &mut self,
        pkt: Option<&ffmpeg::Packet>,
        mut on_encoded: impl FnMut(&mut ffmpeg::Packet) -> Result<(), TranscodeError>,
    ) -> Result<(), TranscodeError> {
        if let Some(p) = pkt {
            if self.decoder.send_packet(p).is_err() {
                return Ok(());
            }
        } else {
            let _ = self.decoder.send_eof();
        }

        while self.decoder.receive_frame(&mut self.decoded).is_ok() {
            let scaler = match self.scaler.as_mut() {
                Some(s) => s,
                None => {
                    let s = ffmpeg::software::scaling::Context::get(
                        self.decoded.format(),
                        self.decoded.width(),
                        self.decoded.height(),
                        ffmpeg::format::Pixel::YUV420P,
                        self.dst_w,
                        self.dst_h,
                        ffmpeg::software::scaling::Flags::BILINEAR,
                    )
                    .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
                    self.scaler.insert(s)
                }
            };
            unsafe {
                ffi::av_frame_make_writable(self.scaled.as_mut_ptr());
            }
            scaler
                .run(&self.decoded, &mut self.scaled)
                .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
            self.scaled.set_pts(Some(self.next_pts));
            self.next_pts += 1;

            if self.encoder.send_frame(&self.scaled).is_ok() {
                while self.encoder.receive_packet(&mut self.out_pkt).is_ok() {
                    let res = on_encoded(&mut self.out_pkt);
                    unsafe {
                        ffi::av_packet_unref(self.out_pkt.as_mut_ptr());
                    }
                    res?;
                }
            }
        }

        if pkt.is_none() {
            let _ = self.encoder.send_eof();
            while self.encoder.receive_packet(&mut self.out_pkt).is_ok() {
                let res = on_encoded(&mut self.out_pkt);
                unsafe {
                    ffi::av_packet_unref(self.out_pkt.as_mut_ptr());
                }
                res?;
            }
        }
        Ok(())
    }
}

/// Estimates one video frame's duration in `in_vid_tb` ticks for backfilling
/// missing Matroska DTS values on leading I/P frames after a seek.
fn estimate_frame_duration(in_vid_fps: ffmpeg::Rational, in_vid_tb: ffmpeg::Rational) -> i64 {
    if in_vid_fps.numerator() > 0
        && in_vid_fps.denominator() > 0
        && in_vid_tb.numerator() > 0
        && in_vid_tb.denominator() > 0
    {
        let num = in_vid_fps.denominator() as i128 * in_vid_tb.denominator() as i128;
        let den = in_vid_fps.numerator() as i128 * in_vid_tb.numerator() as i128;
        if den > 0 {
            return ((num + den / 2) / den).max(1) as i64;
        }
    }
    if in_vid_tb.numerator() > 0 && in_vid_tb.denominator() > 0 {
        ((in_vid_tb.denominator() as i64) / (24 * in_vid_tb.numerator() as i64)).max(1)
    } else {
        1
    }
}

/// Pure timestamp rebaser for video remuxing.
///
/// Matroska containers omit DTS on the first few packets after a seek (until
/// libavformat observes enough frames to infer B-frame reorder delay). Naively
/// substituting PTS for missing DTS on a future-displayed P-frame jumps DTS
/// forward, crushing all subsequent B-frames and freezing the first video frame.
/// Instead, we buffer leading `dts = None` packets until the first real DTS
/// anchor arrives and backfill their DTS by stepping backward by `frame_dur`.
#[derive(Debug)]
struct RemuxVideoTimestampState {
    frame_dur: i64,
    base_dts: Option<i64>,
    last_dts: Option<i64>,
}

impl RemuxVideoTimestampState {
    fn new(frame_dur: i64) -> Self {
        Self {
            frame_dur: frame_dur.max(1),
            base_dts: None,
            last_dts: None,
        }
    }

    /// Computes `(rebased_dts, rebased_pts)` for a packet once `base_dts` is set.
    fn rebase_packet(&mut self, raw_dts: Option<i64>, raw_pts: Option<i64>) -> (i64, i64) {
        let base = *self
            .base_dts
            .get_or_insert_with(|| raw_dts.or(raw_pts).unwrap_or(0));
        let mut dts = match raw_dts {
            Some(d) => d - base,
            None => self.last_dts.map(|prev| prev + self.frame_dur).unwrap_or(0),
        };
        if let Some(prev) = self.last_dts
            && dts <= prev
        {
            dts = prev + 1;
        }
        self.last_dts = Some(dts);
        let mut pts = match raw_pts {
            Some(p) => p - base,
            None => dts,
        };
        if pts < dts {
            pts = dts;
        }
        (dts, pts)
    }

    /// Establishes `base_dts` from the first observed real `anchor_dts` after
    /// `pending_count` leading packets that had `dts = None`, returning the
    /// synthetic raw DTS values for each pending packet.
    fn backfill_leading_dts(&mut self, pending_count: usize, anchor_dts: i64) -> Vec<i64> {
        let first_dts = anchor_dts - (pending_count as i64) * self.frame_dur;
        self.base_dts = Some(first_dts);
        (0..pending_count)
            .map(|i| first_dts + (i as i64) * self.frame_dur)
            .collect()
    }
}

fn packet_ts_seconds(ts: Option<i64>, tb: ffmpeg::Rational) -> Option<f64> {
    let v = ts?;
    if tb.denominator() > 0 {
        Some(v as f64 * tb.numerator() as f64 / tb.denominator() as f64)
    } else {
        None
    }
}

fn select_audio_stream<'a>(
    ictx: &'a ffmpeg::format::context::Input,
    requested_index: Option<usize>,
) -> Option<ffmpeg::Stream<'a>> {
    if let Some(idx) = requested_index
        && let Some(s) = ictx
            .streams()
            .find(|s| s.index() == idx && s.parameters().medium() == ffmpeg::media::Type::Audio)
    {
        return Some(s);
    }
    ictx.streams().best(ffmpeg::media::Type::Audio)
}

#[allow(clippy::too_many_arguments)]
fn run_fmp4_stream_sync(
    input_path: &Path,
    copy_video: bool,
    hwaccel: HwAccel,
    start_secs: Option<f64>,
    max_height: Option<u32>,
    video_bitrate: Option<u32>,
    audio_stream_index: Option<usize>,
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
) -> Result<(), TranscodeError> {
    ensure_ffmpeg_init();
    let mut ictx =
        ffmpeg::format::input(input_path).map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

    if let Some(secs) = start_secs
        && secs > 0.0
    {
        let ts = (secs * 1_000_000.0) as i64;
        let _ = ictx.seek(ts, ..ts);
    }

    let video_stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| TranscodeError::Ffmpeg("no video stream found".into()))?;
    let in_vid_idx = video_stream.index();
    let in_vid_tb = video_stream.time_base();
    let in_vid_fps = video_stream.avg_frame_rate();
    let in_vid_sar: ffmpeg::Rational =
        unsafe { (*video_stream.as_ptr()).sample_aspect_ratio.into() };
    let in_vid_params = video_stream.parameters();

    let audio_info = select_audio_stream(&ictx, audio_stream_index)
        .map(|s| (s.index(), s.time_base(), s.parameters()));

    let target_bitrate = video_bitrate.unwrap_or(4_000_000).clamp(150_000, 40_000_000) as usize;
    let mut video_tx = if copy_video && max_height.is_none() && video_bitrate.is_none() {
        None
    } else {
        Some(VideoTranscoder::new(
            in_vid_params.clone(),
            in_vid_fps,
            in_vid_sar,
            hwaccel,
            max_height,
            target_bitrate,
        )?)
    };

    let mut audio_tx = match &audio_info {
        Some((_, _, params)) => Some(AudioTranscoder::new(params.clone(), 192_000)?),
        None => None,
    };

    unsafe {
        let fmt_name = CString::new("mp4").unwrap();
        let mut octx: *mut ffi::AVFormatContext = ptr::null_mut();
        if ffi::avformat_alloc_output_context2(&mut octx, ptr::null(), fmt_name.as_ptr(), ptr::null())
            < 0
            || octx.is_null()
        {
            return Err(TranscodeError::Ffmpeg("avformat_alloc_output_context2 failed".into()));
        }

        let avio_buf_size = 64 * 1024;
        let avio_buf = ffi::av_malloc(avio_buf_size) as *mut u8;
        let sink = Box::into_raw(Box::new(StreamSink { tx, closed: false }));
        let avio_ctx = ffi::avio_alloc_context(
            avio_buf,
            avio_buf_size as c_int,
            1,
            sink as *mut c_void,
            None,
            Some(avio_write_packet),
            None,
        );
        if avio_ctx.is_null() {
            ffi::av_free(avio_buf as *mut c_void);
            let _ = Box::from_raw(sink);
            ffi::avformat_free_context(octx);
            return Err(TranscodeError::Ffmpeg("avio_alloc_context failed".into()));
        }
        (*octx).pb = avio_ctx;
        (*octx).flags |= ffi::AVFMT_FLAG_CUSTOM_IO;

        let out_vid_stream = ffi::avformat_new_stream(octx, ptr::null());
        if let Some(ref vtx) = video_tx {
            ffi::avcodec_parameters_from_context((*out_vid_stream).codecpar, vtx.encoder.as_ptr());
            (*out_vid_stream).time_base = (*vtx.encoder.as_ptr()).time_base;
            (*out_vid_stream).sample_aspect_ratio = ffi::AVRational { num: 1, den: 1 };
            (*(*out_vid_stream).codecpar).sample_aspect_ratio = ffi::AVRational { num: 1, den: 1 };
        } else {
            ffi::avcodec_parameters_copy((*out_vid_stream).codecpar, in_vid_params.as_ptr());
            // Browsers (Safari & Chrome) require the `hvc1` FourCC tag for HEVC in fMP4
            (*(*out_vid_stream).codecpar).codec_tag = if in_vid_params.id() == ffmpeg::codec::Id::HEVC {
                u32::from_le_bytes(*b"hvc1")
            } else {
                0
            };
            (*out_vid_stream).time_base = in_vid_tb.into();
            if in_vid_sar.numerator() > 0 && in_vid_sar.denominator() > 0 {
                (*out_vid_stream).sample_aspect_ratio = in_vid_sar.into();
                (*(*out_vid_stream).codecpar).sample_aspect_ratio = in_vid_sar.into();
            }
        }
        let out_vid_idx = (*out_vid_stream).index;

        let out_aud_idx = if let Some(ref atx) = audio_tx {
            let out_aud_stream = ffi::avformat_new_stream(octx, ptr::null());
            ffi::avcodec_parameters_from_context((*out_aud_stream).codecpar, atx.encoder.as_ptr());
            (*out_aud_stream).time_base = (*atx.encoder.as_ptr()).time_base;
            Some((*out_aud_stream).index)
        } else {
            None
        };

        let mut opts: *mut ffi::AVDictionary = ptr::null_mut();
        let k = CString::new("movflags").unwrap();
        let v = CString::new("frag_keyframe+empty_moov+default_base_moof").unwrap();
        ffi::av_dict_set(&mut opts, k.as_ptr(), v.as_ptr(), 0);
        let hdr_ret = ffi::avformat_write_header(octx, &mut opts);
        ffi::av_dict_free(&mut opts);

        if hdr_ret < 0 {
            cleanup_custom_octx(octx, avio_ctx, sink);
            return Err(TranscodeError::Ffmpeg("avformat_write_header failed".into()));
        }

        let out_vid_tb = (*(*(*octx).streams.offset(out_vid_idx as isize))).time_base;
        let out_aud_tb = out_aud_idx
            .map(|idx| (*(*(*octx).streams.offset(idx as isize))).time_base);

        let frame_dur = estimate_frame_duration(in_vid_fps, in_vid_tb);
        let mut vid_ts = RemuxVideoTimestampState::new(frame_dur);
        let mut pending_vid: Vec<ffmpeg::Packet> = Vec::new();
        let mut waiting_keyframe = true;
        let mut first_vid_pts_sec: Option<f64> = None;
        let mut audio_started = false;

        let write_remux_vid = |mut pkt: ffmpeg::Packet,
                               raw_dts: Option<i64>,
                               vid_ts: &mut RemuxVideoTimestampState| {
            let raw_pts = pkt.pts();
            let (dts, pts) = vid_ts.rebase_packet(raw_dts, raw_pts);
            let p = pkt.as_mut_ptr();
            (*p).dts = dts;
            (*p).pts = pts;
            (*p).stream_index = out_vid_idx;
            (*p).pos = -1;
            ffi::av_packet_rescale_ts(p, in_vid_tb.into(), out_vid_tb);
            let _ = ffi::av_interleaved_write_frame(octx, p);
        };

        for (stream, packet) in ictx.packets() {
            if (*sink).closed || (*sink).tx.is_closed() {
                (*sink).closed = true;
                info!(path = %input_path.display(), "stopping fMP4 transcode: client disconnected");
                break;
            }
            let s_idx = stream.index();
            if s_idx == in_vid_idx {
                if waiting_keyframe {
                    if !packet.is_key() {
                        continue;
                    }
                    waiting_keyframe = false;
                    first_vid_pts_sec = packet_ts_seconds(packet.pts().or(packet.dts()), in_vid_tb);
                }
                if let Some(ref mut vtx) = video_tx {
                    let enc_tb = (*vtx.encoder.as_ptr()).time_base;
                    let _ = vtx.process_packet(Some(&packet), |out_pkt| {
                        let p = out_pkt.as_mut_ptr();
                        (*p).stream_index = out_vid_idx;
                        ffi::av_packet_rescale_ts(p, enc_tb, out_vid_tb);
                        let _ = ffi::av_interleaved_write_frame(octx, p);
                        Ok(())
                    });
                } else if vid_ts.base_dts.is_none() {
                    if let Some(anchor_dts) = packet.dts() {
                        let synth = vid_ts.backfill_leading_dts(pending_vid.len(), anchor_dts);
                        for (p_pkt, s_dts) in pending_vid.drain(..).zip(synth) {
                            write_remux_vid(p_pkt, Some(s_dts), &mut vid_ts);
                        }
                        write_remux_vid(packet, Some(anchor_dts), &mut vid_ts);
                    } else {
                        pending_vid.push(packet);
                        if pending_vid.len() >= 16 {
                            for p_pkt in pending_vid.drain(..) {
                                let d = p_pkt.dts();
                                write_remux_vid(p_pkt, d, &mut vid_ts);
                            }
                        }
                    }
                } else {
                    let d = packet.dts();
                    write_remux_vid(packet, d, &mut vid_ts);
                }
            } else if let Some((in_aud_idx, in_aud_tb, _)) = audio_info
                && s_idx == in_aud_idx
                && !waiting_keyframe
                && let (Some(atx), Some(aud_out_idx), Some(aud_tb)) =
                    (audio_tx.as_mut(), out_aud_idx, out_aud_tb)
            {
                if let (Some(vid_start), Some(aud_ts)) = (
                    first_vid_pts_sec,
                    packet_ts_seconds(packet.pts().or(packet.dts()), in_aud_tb),
                ) {
                    // Drop audio packets that belong before the first video keyframe
                    if !audio_started && aud_ts < vid_start - 0.04 {
                        continue;
                    }
                    if !audio_started {
                        let delta = aud_ts - vid_start;
                        if delta > 0.04 && delta < 5.0 {
                            atx.next_pts = (delta * 48_000.0).round() as i64;
                        }
                        audio_started = true;
                    }
                } else {
                    audio_started = true;
                }
                let enc_tb = (*atx.encoder.as_ptr()).time_base;
                let _ = atx.process_packet(Some(&packet), |out_pkt| {
                    let p = out_pkt.as_mut_ptr();
                    (*p).stream_index = aud_out_idx;
                    ffi::av_packet_rescale_ts(p, enc_tb, aud_tb);
                    let _ = ffi::av_interleaved_write_frame(octx, p);
                    Ok(())
                });
            }
        }

        if !(*sink).closed && !(*sink).tx.is_closed() {
            for p_pkt in pending_vid.drain(..) {
                let d = p_pkt.dts();
                write_remux_vid(p_pkt, d, &mut vid_ts);
            }
            if let Some(ref mut vtx) = video_tx {
                let enc_tb = (*vtx.encoder.as_ptr()).time_base;
                let _ = vtx.process_packet(None, |out_pkt| {
                    let p = out_pkt.as_mut_ptr();
                    (*p).stream_index = out_vid_idx;
                    ffi::av_packet_rescale_ts(p, enc_tb, out_vid_tb);
                    let _ = ffi::av_interleaved_write_frame(octx, p);
                    Ok(())
                });
            }
            if let (Some(atx), Some(aud_out_idx), Some(aud_tb)) =
                (audio_tx.as_mut(), out_aud_idx, out_aud_tb)
            {
                let enc_tb = (*atx.encoder.as_ptr()).time_base;
                let _ = atx.process_packet(None, |out_pkt| {
                    let p = out_pkt.as_mut_ptr();
                    (*p).stream_index = aud_out_idx;
                    ffi::av_packet_rescale_ts(p, enc_tb, aud_tb);
                    let _ = ffi::av_interleaved_write_frame(octx, p);
                    Ok(())
                });
            }
            let _ = ffi::av_write_trailer(octx);
            ffi::avio_flush(avio_ctx);
        }

        cleanup_custom_octx(octx, avio_ctx, sink);
    }

    Ok(())
}

unsafe fn cleanup_custom_octx(
    octx: *mut ffi::AVFormatContext,
    mut avio_ctx: *mut ffi::AVIOContext,
    sink: *mut StreamSink,
) {
    unsafe {
        (*octx).pb = ptr::null_mut();
        ffi::avformat_free_context(octx);
        if !avio_ctx.is_null() {
            if !(*avio_ctx).buffer.is_null() {
                ffi::av_freep(&mut (*avio_ctx).buffer as *mut _ as *mut c_void);
            }
            ffi::avio_context_free(&mut avio_ctx);
        }
        if !sink.is_null() {
            let _ = Box::from_raw(sink);
        }
    }
}

fn run_hls_transcode_sync(
    input_path: &Path,
    output_dir: &Path,
    params: &HlsParams,
    cancel: &AtomicBool,
) -> Result<(), TranscodeError> {
    ensure_ffmpeg_init();
    let mut ictx =
        ffmpeg::format::input(input_path).map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

    if let Some(secs) = params.start_time_secs
        && secs > 0.0
    {
        let ts = (secs * 1_000_000.0) as i64;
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
        .map(|s| (s.index(), s.parameters()));

    let is_h264 = in_vid_params.id() == ffmpeg::codec::Id::H264;
    let mut video_tx = if is_h264 && params.max_height.is_none() {
        None
    } else {
        Some(VideoTranscoder::new(
            in_vid_params.clone(),
            in_vid_fps,
            in_vid_sar,
            params.hwaccel,
            params.max_height,
            params.video_bitrate as usize,
        )?)
    };
    let mut audio_tx = match &audio_info {
        Some((_, p)) => Some(AudioTranscoder::new(p.clone(), params.audio_bitrate as usize)?),
        None => None,
    };

    let playlist_path = output_dir.join("main.m3u8");
    let seg_pattern = output_dir.join("seg_%05d.ts");

    let mut octx = ffmpeg::format::output_as(&playlist_path, "hls")
        .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

    let out_vid_idx = {
        let mut s = octx
            .add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::H264))
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        if let Some(ref vtx) = video_tx {
            s.set_parameters(&vtx.encoder);
        } else {
            s.set_parameters(in_vid_params);
        }
        s.index()
    };

    let out_aud_idx = if let Some(ref atx) = audio_tx {
        let mut s = octx
            .add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::AAC))
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        s.set_parameters(&atx.encoder);
        Some(s.index())
    } else {
        None
    };

    let mut opts = ffmpeg::Dictionary::new();
    let seg_secs = params.segment_seconds.to_string();
    let seg_pat_str = seg_pattern.to_string_lossy().to_string();
    opts.set("hls_time", &seg_secs);
    opts.set("hls_list_size", "0");
    opts.set("hls_playlist_type", "event");
    opts.set("hls_segment_filename", &seg_pat_str);

    octx.write_header_with(opts)
        .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

    let out_vid_tb = octx.stream(out_vid_idx).unwrap().time_base();
    let out_aud_tb = out_aud_idx.map(|i| octx.stream(i).unwrap().time_base());

    for (stream, mut packet) in ictx.packets() {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let s_idx = stream.index();
        if s_idx == in_vid_idx {
            if let Some(ref mut vtx) = video_tx {
                let enc_tb = vtx.encoder.time_base();
                let _ = vtx.process_packet(Some(&packet), |out_pkt| {
                    out_pkt.set_stream(out_vid_idx);
                    out_pkt.rescale_ts(enc_tb, out_vid_tb);
                    let _ = out_pkt.write_interleaved(&mut octx);
                    Ok(())
                });
            } else {
                packet.set_stream(out_vid_idx);
                packet.rescale_ts(in_vid_tb, out_vid_tb);
                let _ = packet.write_interleaved(&mut octx);
            }
        } else if let Some((in_aud_idx, _)) = audio_info
            && s_idx == in_aud_idx
            && let (Some(atx), Some(aud_idx), Some(aud_tb)) =
                (audio_tx.as_mut(), out_aud_idx, out_aud_tb)
        {
            let enc_tb = atx.encoder.time_base();
            let _ = atx.process_packet(Some(&packet), |out_pkt| {
                out_pkt.set_stream(aud_idx);
                out_pkt.rescale_ts(enc_tb, aud_tb);
                let _ = out_pkt.write_interleaved(&mut octx);
                Ok(())
            });
        }
    }

    let _ = octx.write_trailer();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hwaccel_encoder_mapping() {
        assert_eq!(HwAccel::parse("videotoolbox").video_encoder(), "h264_videotoolbox");
        assert_eq!(HwAccel::parse("nvenc").video_encoder(), "h264_nvenc");
        assert_eq!(HwAccel::parse("none").video_encoder(), "libx264");
    }

    #[test]
    fn builds_valid_master_playlist() {
        let m3u8 = build_master_playlist("abc123", "sess1", 4_000_000, 1920, 1080);
        assert!(m3u8.starts_with("#EXTM3U"));
        assert!(m3u8.contains("/Videos/abc123/hls/sess1/main.m3u8"));
    }

    #[test]
    fn compute_scaled_dimensions_preserves_anamorphic_sar() {
        // Square pixels 1920x800 (2.40:1) scaled to 240p -> 576x240
        assert_eq!(
            compute_scaled_dimensions(1920, 800, ffmpeg::Rational::new(1, 1), Some(240)),
            (576, 240)
        );
        // Anamorphic 480p 640x480 with SAR 4:3 (16:9 DAR) scaled to 240p -> 428x240 (16:9 square pixels)
        assert_eq!(
            compute_scaled_dimensions(640, 480, ffmpeg::Rational::new(4, 3), Some(240)),
            (428, 240)
        );
        // Anamorphic 480p 640x480 with SAR 16:9 (2.37:1 DAR) scaled to 240p -> 570x240
        assert_eq!(
            compute_scaled_dimensions(640, 480, ffmpeg::Rational::new(16, 9), Some(240)),
            (570, 240)
        );
        // Unspecified SAR (0/1) falls back to 1:1
        assert_eq!(
            compute_scaled_dimensions(1280, 720, ffmpeg::Rational::new(0, 1), Some(360)),
            (640, 360)
        );
    }

    #[test]
    fn compute_image_resize_dimensions_scales_without_upscaling() {
        // 1000x1500 portrait poster -> maxWidth=300 -> 300x450
        assert_eq!(
            compute_image_resize_dimensions(1000, 1500, Some(300), None),
            Some((300, 450))
        );
        // 1920x1080 backdrop -> maxWidth=480, maxHeight=480 -> 480x270
        assert_eq!(
            compute_image_resize_dimensions(1920, 1080, Some(480), Some(480)),
            Some((480, 270))
        );
        // Never upscales when already smaller than requested bounds
        assert_eq!(
            compute_image_resize_dimensions(240, 360, Some(300), None),
            None
        );
        // Both None -> None
        assert_eq!(compute_image_resize_dimensions(1920, 1080, None, None), None);
    }

    #[test]
    fn remux_timestamp_state_backfills_missing_mkv_dts_after_seek() {
        // 23.976fps in 1/1000ms timebase -> 42ms frame duration
        let fd = estimate_frame_duration(
            ffmpeg::Rational::new(24000, 1001),
            ffmpeg::Rational::new(1, 1000),
        );
        assert_eq!(fd, 42);

        // Real-world Matroska packet sequence after seeking to 600s:
        // P0 (I): pts=598598, dts=None
        // P1 (P): pts=598765, dts=None
        // P2 (B): pts=598681, dts=Some(598598)
        // P3 (B): pts=598640, dts=Some(598640)
        // P4 (B): pts=598723, dts=Some(598681)
        let mut state = RemuxVideoTimestampState::new(fd);
        let synth = state.backfill_leading_dts(2, 598_598);
        assert_eq!(synth, vec![598_514, 598_556]);

        let p0 = state.rebase_packet(Some(synth[0]), Some(598_598));
        let p1 = state.rebase_packet(Some(synth[1]), Some(598_765));
        let p2 = state.rebase_packet(Some(598_598), Some(598_681));
        let p3 = state.rebase_packet(Some(598_640), Some(598_640));
        let p4 = state.rebase_packet(Some(598_681), Some(598_723));

        // DTS must be strictly monotonic ~42ms steps starting at 0
        assert_eq!(p0, (0, 84));
        assert_eq!(p1, (42, 251));
        assert_eq!(p2, (84, 167));
        assert_eq!(p3, (126, 126));
        assert_eq!(p4, (167, 209));

        // Sorted presentation timestamps must form smooth ~42ms intervals (no frozen first frame)
        let mut pts_order = [p0.1, p1.1, p2.1, p3.1, p4.1];
        pts_order.sort_unstable();
        assert_eq!(pts_order, [84, 126, 167, 209, 251]);
        for pair in pts_order.windows(2) {
            let step = pair[1] - pair[0];
            assert!((41..=42).contains(&step), "unexpected PTS gap: {step}ms");
        }
    }
}
