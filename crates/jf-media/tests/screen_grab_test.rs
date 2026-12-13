//! Video thumbnails taken in a media worker, as upstream's screen grabber takes them.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use ffmpeg_next as ffmpeg;
use jf_media::extract_thumbnail_jpeg;
use jf_media::worker::set_worker_executable;

use common::ffmpeg;

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("jf-grab-{name}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn encode(dir: &Path, name: &str, source: &str, extra: &[&str]) -> PathBuf {
    let clip = dir.join(name);
    let status = Command::new(ffmpeg())
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", source])
        .args(extra)
        .arg(&clip)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "{source}");
    clip
}

/// The size of a JPEG and the luma at its centre.
fn centre_luma(jpeg: &Path) -> ((u32, u32), u8) {
    jf_media::ensure_ffmpeg_init();
    let mut ictx = ffmpeg::format::input(&jpeg).unwrap();
    let stream = ictx.streams().best(ffmpeg::media::Type::Video).unwrap();
    let index = stream.index();
    let ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters()).unwrap();
    let mut decoder = ctx.decoder().video().unwrap();
    let mut frame = ffmpeg::frame::Video::empty();
    for (s, packet) in ictx.packets() {
        if s.index() == index {
            decoder.send_packet(&packet).unwrap();
        }
    }
    decoder.send_eof().unwrap();
    decoder.receive_frame(&mut frame).unwrap();
    let (w, h) = (frame.width(), frame.height());
    let y = frame.data(0)[(h / 2) as usize * frame.stride(0) + (w / 2) as usize];
    ((w, h), y)
}

/// Full-range luma of limited-range `y`.
fn full_range(y: f64) -> f64 {
    (y - 16.0) * 255.0 / 219.0
}

#[tokio::test]
async fn the_thumbnail_is_a_representative_frame_from_a_tenth_into_the_video() {
    set_worker_executable(Some(env!("CARGO_BIN_EXE_jf-media-worker").into()));
    let dir = test_dir("tenth");
    // 100 s whose luma is 16 + 2 * floor(t), with one black frame at exactly 10 s.
    let clip = encode(
        &dir,
        "ramp.mkv",
        "nullsrc=s=320x240:r=5:d=100,format=yuv420p,geq=lum='if(between(T,9.99,10.01),16,16+2*floor(T))':cb=128:cr=128",
        &["-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-pix_fmt", "yuv420p"],
    );
    let out = dir.join("thumbs/x.jpg");
    assert!(extract_thumbnail_jpeg(&clip, &out).await);
    let (size, luma) = centre_luma(&out);
    assert_eq!(size, (320, 240));
    // One of the 24 frames from 10 s (10 to 14.6 s: luma 36 to 44), not the black one, not 15 s.
    let (low, high) = (full_range(36.0) - 3.0, full_range(44.0) + 3.0);
    assert!((low..=high).contains(&f64::from(luma)), "luma {luma} not in {low}..{high}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn short_wide_anamorphic_and_hdr_videos_get_thumbnails() {
    set_worker_executable(Some(env!("CARGO_BIN_EXE_jf-media-worker").into()));
    let dir = test_dir("kinds");
    // Shorter than 24 frames after a tenth: what there is.
    let short = encode(&dir, "short.mkv", "testsrc=s=320x240:r=5:d=3", &["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
    assert!(extract_thumbnail_jpeg(&short, &dir.join("short.jpg")).await);

    // Anamorphic 720x480 shown at 16:9: square pixels.
    let anamorphic = encode(
        &dir,
        "anamorphic.mkv",
        "testsrc=s=720x480:r=5:d=5",
        &["-vf", "setsar=32/27", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"],
    );
    assert!(extract_thumbnail_jpeg(&anamorphic, &dir.join("anamorphic.jpg")).await);
    assert_eq!(centre_luma(&dir.join("anamorphic.jpg")).0, (854, 480));

    // Wider than 1280: scaled down.
    let wide = encode(&dir, "wide.mkv", "testsrc=s=1920x1080:r=5:d=3", &["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
    assert!(extract_thumbnail_jpeg(&wide, &dir.join("wide.jpg")).await);
    assert_eq!(centre_luma(&dir.join("wide.jpg")).0, (1280, 720));

    // HDR10: tone-mapped. A mid-grey PQ signal (about 100 nits) comes out far brighter than its
    // code value read as SDR.
    let hdr = encode(
        &dir,
        "hdr.mkv",
        "color=c=0x808080:s=320x240:r=5:d=5,format=yuv420p10le,setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc",
        &["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le"],
    );
    assert!(extract_thumbnail_jpeg(&hdr, &dir.join("hdr.jpg")).await);
    let (_, luma) = centre_luma(&dir.join("hdr.jpg"));
    let sdr = encode(&dir, "sdr.mkv", "color=c=0x808080:s=320x240:r=5:d=5", &["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
    assert!(extract_thumbnail_jpeg(&sdr, &dir.join("sdr.jpg")).await);
    let (_, sdr_luma) = centre_luma(&dir.join("sdr.jpg"));
    assert!(luma.abs_diff(sdr_luma) > 20, "HDR {luma} vs SDR {sdr_luma}: not tone-mapped");

    // No video: none.
    let audio = dir.join("tone.mka");
    let status = Command::new(ffmpeg())
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=duration=5", "-c:a", "aac"])
        .arg(&audio)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(!extract_thumbnail_jpeg(&audio, &dir.join("audio.jpg")).await);
    assert!(!dir.join("audio.jpg").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_recording_whose_timestamps_start_late_is_grabbed_a_tenth_in() {
    set_worker_executable(Some(env!("CARGO_BIN_EXE_jf-media-worker").into()));
    let dir = test_dir("late-start");
    // As a DVR recording: MPEG-TS whose timestamps start at 30000 s.
    let clip = encode(
        &dir,
        "recording.ts",
        "nullsrc=s=320x240:r=5:d=100,format=yuv420p,geq=lum='16+2*floor(T)':cb=128:cr=128",
        &["-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-pix_fmt", "yuv420p", "-output_ts_offset", "30000"],
    );
    let out = dir.join("thumbs/x.jpg");
    assert!(extract_thumbnail_jpeg(&clip, &out).await);
    let (_, luma) = centre_luma(&out);
    // From 10 s on (luma 36 to 44), not from the start.
    let (low, high) = (full_range(36.0) - 3.0, full_range(44.0) + 3.0);
    assert!((low..=high).contains(&f64::from(luma)), "luma {luma} not in {low}..{high}");
    let _ = std::fs::remove_dir_all(&dir);
}
