//! Trickplay sheets made in a media worker, as the server makes them.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use ffmpeg_next as ffmpeg;
use jf_media::trickplay::{generate_trickplay, sheet_dir_name, TrickplayParams};
use jf_media::worker::set_worker_executable;

use common::ffmpeg;

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("jf-trickplay-{name}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A 320x240 H.264 + AAC clip of `seconds` whose luma is `16 + 4 * floor(t)` during second `t`,
/// with a keyframe every `gop_secs` seconds (5 fps).
fn make_ramp(dir: &Path, seconds: u32, gop_secs: u32) -> PathBuf {
    let clip = dir.join("ramp.mkv");
    let status = Command::new(ffmpeg())
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(format!(
            "nullsrc=s=320x240:r=5:d={seconds},format=yuv420p,geq=lum='16+4*floor(T)':cb=128:cr=128"
        ))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:duration={seconds}"))
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g"])
        .arg((gop_secs * 5).to_string())
        .args(["-c:a", "aac", "-shortest"])
        .arg(&clip)
        .status()
        .expect("run ffmpeg");
    assert!(status.success());
    clip
}

/// The size of a JPEG and the luma at the centre of each `w`x`h` tile, row by row.
fn tile_lumas(jpeg: &Path, w: u32, h: u32) -> ((u32, u32), Vec<u8>) {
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
    let (fw, fh) = (frame.width(), frame.height());
    let stride = frame.stride(0);
    let y = frame.data(0);
    let mut lumas = Vec::new();
    for row in 0..fh / h {
        for col in 0..fw / w {
            let (cx, cy) = ((col * w + w / 2) as usize, (row * h + h / 2) as usize);
            lumas.push(y[cy * stride + cx]);
        }
    }
    ((fw, fh), lumas)
}

/// The full-range luma of limited-range luma `y`, as the sheets store it.
fn full_range(y: u32) -> i32 {
    ((y as f64 - 16.0) * 255.0 / 219.0).round() as i32
}

fn assert_close(actual: &[u8], expected: &[i32]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((*a as i32 - e).abs() <= 4, "{actual:?} vs {expected:?}");
    }
}

fn params(widths: Vec<u32>, keyframes_only: bool) -> TrickplayParams {
    TrickplayParams {
        widths,
        interval_ms: 10_000,
        tile_width: 2,
        tile_height: 2,
        jpeg_quality: 90,
        keyframes_only,
        threads: 1,
    }
}

#[tokio::test]
async fn sheets_hold_one_frame_per_interval_in_order() {
    set_worker_executable(Some(env!("CARGO_BIN_EXE_jf-media-worker").into()));
    let dir = test_dir("order");
    let clip = make_ramp(&dir, 60, 1);
    let out = dir.join("out");

    let sheets = generate_trickplay(&clip, &out, params(vec![160, 320], false), 10).await.unwrap();

    assert_eq!(sheets.len(), 2);
    let small = sheets.iter().find(|s| s.width == 160).unwrap();
    assert_eq!((small.height, small.thumbnail_count), (120, 6));
    assert!(small.bandwidth > 0);
    let large = sheets.iter().find(|s| s.width == 320).unwrap();
    assert_eq!((large.height, large.thumbnail_count), (240, 6));
    assert_eq!((small.video_width, large.video_width), (320, 320));

    // Frames at 0, 10, ... 50 s: luma 16 + 4 * t.
    let expected: Vec<i32> = (0..6).map(|k| full_range(16 + 40 * k)).collect();
    let sheet_dir = out.join(sheet_dir_name(160, 2, 2));
    assert_eq!(sheet_dir_name(160, 2, 2), "160 - 2x2");
    let (size, first) = tile_lumas(&sheet_dir.join("0.jpg"), 160, 120);
    // Every sheet is the full grid, the last one too.
    assert_eq!(size, (320, 240));
    assert_close(&first, &expected[..4]);
    let (size, second) = tile_lumas(&sheet_dir.join("1.jpg"), 160, 120);
    assert_eq!(size, (320, 240));
    // The rest of the last sheet is black.
    assert_close(&second, &[expected[4], expected[5], 0, 0]);
    assert!(!sheet_dir.join("2.jpg").exists());

    let (size, first) = tile_lumas(&out.join(sheet_dir_name(320, 2, 2)).join("0.jpg"), 320, 240);
    assert_eq!(size, (640, 480));
    assert_close(&first, &expected[..4]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn keyframes_only_takes_the_keyframes() {
    set_worker_executable(Some(env!("CARGO_BIN_EXE_jf-media-worker").into()));
    let dir = test_dir("keyframes");
    let clip = make_ramp(&dir, 40, 5);
    let out = dir.join("out");
    let sheets = generate_trickplay(&clip, &out, params(vec![160], true), 10).await.unwrap();
    assert_eq!(sheets[0].thumbnail_count, 4);
    let (_, lumas) = tile_lumas(&out.join(sheet_dir_name(160, 2, 2)).join("0.jpg"), 160, 120);
    let expected: Vec<i32> = (0..4).map(|k| full_range(16 + 40 * k)).collect();
    assert_close(&lumas, &expected);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_file_without_video_or_shorter_than_an_interval_is_refused() {
    set_worker_executable(Some(env!("CARGO_BIN_EXE_jf-media-worker").into()));
    let dir = test_dir("refused");
    let audio = dir.join("tone.mka");
    let status = Command::new(ffmpeg())
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=duration=30", "-c:a", "aac"])
        .arg(&audio)
        .status()
        .unwrap();
    assert!(status.success());
    let err = generate_trickplay(&audio, &dir.join("a"), params(vec![160], false), 10).await.unwrap_err();
    assert!(err.contains("video"), "{err}");

    let short = make_ramp(&dir, 5, 1);
    let err = generate_trickplay(&short, &dir.join("b"), params(vec![160], false), 10).await.unwrap_err();
    assert!(err.contains("shorter"), "{err}");

    let err = generate_trickplay(&dir.join("missing.mkv"), &dir.join("c"), params(vec![160], false), 10)
        .await
        .unwrap_err();
    assert!(!err.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn hdr_frames_are_tone_mapped() {
    set_worker_executable(Some(env!("CARGO_BIN_EXE_jf-media-worker").into()));
    let dir = test_dir("hdr");
    let grey = |name: &str, filters: &str, pix: &str| {
        let clip = dir.join(name);
        let status = Command::new(ffmpeg())
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg(format!("color=c=0x808080:s=320x240:r=5:d=12{filters}"))
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", pix])
            .arg(&clip)
            .status()
            .expect("run ffmpeg");
        assert!(status.success());
        clip
    };
    let hdr = grey(
        "hdr.mkv",
        ",format=yuv420p10le,setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc",
        "yuv420p10le",
    );
    let sdr = grey("sdr.mkv", "", "yuv420p");
    let mut lumas = Vec::new();
    for (clip, out) in [(&hdr, dir.join("h")), (&sdr, dir.join("s"))] {
        let p = TrickplayParams { interval_ms: 5_000, ..params(vec![160], false) };
        let sheets = generate_trickplay(clip, &out, p, 10).await.unwrap();
        assert_eq!((sheets[0].width, sheets[0].height, sheets[0].thumbnail_count), (160, 120, 3));
        let (_, tiles) = tile_lumas(&out.join(sheet_dir_name(160, 2, 2)).join("0.jpg"), 160, 120);
        lumas.push(tiles[0]);
    }
    // A mid-grey PQ signal (about 100 nits) comes out far brighter than its code value read as SDR.
    assert!(lumas[0].abs_diff(lumas[1]) > 20, "HDR {} vs SDR {}: not tone-mapped", lumas[0], lumas[1]);
    let _ = std::fs::remove_dir_all(&dir);
}
