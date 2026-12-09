//! Hardened entry points for opening untrusted media with libav.
//!
//! Every libav input in this crate goes through [`open_input`], which restricts the protocols to
//! plain local files and the demuxers to a fixed list of expected containers. Image and thumbnail
//! decoders go through [`open_bounded_video_decoder`], which rejects oversized pictures.

use std::path::Path;

use ffmpeg_next as ffmpeg;
use ffmpeg_next::Dictionary;

/// Demuxers that may be probed. libav matches each component of a comma-named demuxer
/// (e.g. `mov,mp4,m4a,3gp,3g2,mj2`). The list also applies to nested opens. Never playlists
/// (`hls`, `concat`), `lavfi`, devices or network demuxers.
pub const ALLOWED_DEMUXERS: &str = concat!(
    // Video containers.
    "matroska,mov,mp4,avi,mpegts,mpeg,flv,asf,ogg,rm,dv,wtv,mxf,nut,",
    // Audio.
    "wav,flac,mp3,aac,ac3,eac3,dts,truehd,w64,aiff,ape,wv,dsf,iff,mpc,mpc8,tta,tak,caf,amr,",
    // Images.
    "image2,png_pipe,jpeg_pipe,webp_pipe,bmp_pipe,tiff_pipe,gif,",
    // Subtitles.
    "srt,ass,webvtt,sami,microdvd,subviewer,mpsub,vobsub,",
    // Raw video streams.
    "h264,hevc,m4v,mpegvideo,vc1",
);

/// Largest decoded picture (width * height) accepted by image and thumbnail decoders.
pub const MAX_IMAGE_PIXELS: i64 = 50_000_000;

/// Open a local media file with `protocol_whitelist=file` and a `format_whitelist` of
/// [`ALLOWED_DEMUXERS`].
pub fn open_input(path: &Path) -> Result<ffmpeg::format::context::Input, ffmpeg::Error> {
    let mut opts = Dictionary::new();
    opts.set("protocol_whitelist", "file");
    opts.set("format_whitelist", ALLOWED_DEMUXERS);
    ffmpeg::format::input_with_dictionary(&path, opts)
}

/// True when `width * height` is within [`MAX_IMAGE_PIXELS`]. Unknown (zero) sizes pass here and
/// are bounded by the decoder's `max_pixels` option instead.
pub fn within_pixel_limit(width: i64, height: i64) -> bool {
    width.saturating_mul(height) <= MAX_IMAGE_PIXELS
}

/// Open a video decoder for `stream`, refusing pictures above [`MAX_IMAGE_PIXELS`] before any
/// decoding happens and setting the decoder's `max_pixels` option as a second guard.
pub fn open_bounded_video_decoder(
    stream: &ffmpeg::format::stream::Stream,
) -> Option<ffmpeg::decoder::Video> {
    let params = stream.parameters();
    let (w, h) = unsafe {
        let p = params.as_ptr();
        ((*p).width as i64, (*p).height as i64)
    };
    if !within_pixel_limit(w, h) {
        tracing::warn!(width = w, height = h, "image exceeds pixel limit, not decoding");
        return None;
    }
    let ctx = ffmpeg::codec::context::Context::from_parameters(params).ok()?;
    let codec = ffmpeg::decoder::find(ctx.id())?;
    let mut opts = Dictionary::new();
    opts.set("max_pixels", &MAX_IMAGE_PIXELS.to_string());
    ctx.decoder().open_as_with(codec, opts).ok()?.video().ok()
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;

    use super::*;

    #[test]
    fn allowed_demuxers_exist_in_libav() {
        crate::probe::ensure_ffmpeg_init();
        for name in ALLOWED_DEMUXERS.split(',') {
            let c_name = CString::new(name).unwrap();
            // SAFETY: `c_name` is a NUL-terminated string that libav only reads.
            let found = unsafe { ffmpeg::ffi::av_find_input_format(c_name.as_ptr()) };
            assert!(!found.is_null(), "libav has no demuxer {name}");
        }
    }

    #[test]
    fn no_playlist_device_or_network_demuxer_is_allowed() {
        let allowed: Vec<&str> = ALLOWED_DEMUXERS.split(',').collect();
        for name in [
            "hls", "dash", "concat", "lavfi", "sdp", "rtsp", "rtp", "sap", "avfoundation",
            "v4l2", "video4linux2", "x11grab", "fbdev", "kmsgrab", "alsa", "pulse", "jack",
            "oss", "dshow", "gdigrab", "vfwcap", "libdc1394", "openal", "decklink",
            "android_camera",
        ] {
            assert!(!allowed.contains(&name), "{name} is allowed");
        }
    }
}
