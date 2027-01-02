use std::process::Command;

use axum::body::Body;
use http::{header, Request, StatusCode};
use serde_json::json;

use crate::common::{ffmpeg_bin, ScratchDir, TestHarness};

const SAMPLE_ASS: &str = "\
[Script Info]
Title: Test ASS Subtitle
ScriptType: v4.00+
PlayResX: 640
PlayResY: 360

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,DejaVu Sans,28,&H0000FFFF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,2,1,2,10,10,20,1
Style: TopBanner,DejaVu Sans,24,&H00FF8000,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,2,0,8,10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.50,0:00:04.25,Default,,0,0,0,,{\\an2}Hello, styled world!
Dialogue: 0,0:00:06.00,0:00:12.50,TopBanner,,0,0,0,,{\\pos(320,60)\\c&H0000FF&}TOP BANNER
";

const SAMPLE_SSA: &str = "\
[Script Info]
Title: Test SSA Subtitle
ScriptType: v4.00

[V4 Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, TertiaryColour, BackColour, Bold, Italic, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, AlphaLevel, Encoding
Style: Default,Arial,20,16777215,65535,65535,0,-1,0,1,2,1,2,10,10,10,0,1

[Events]
Format: Marked, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: Marked=0,0:00:02.00,0:00:05.50,Default,,0,0,0,,{\\pos(100,50)}Hello from SSA!
";

const SAMPLE_SRT: &str = "\
1
00:00:02,000 --> 00:00:05,500
First SRT line

2
00:00:08,250 --> 00:00:12,750
Second SRT line
";

const SAMPLE_VTT: &str = "\
WEBVTT

STYLE
::cue { color: red; }

REGION
id:top
width:50%

00:00:01.000 --> 00:00:04.500
First VTT line

00:00:07.250 --> 00:00:11.000
Second VTT line
";

fn generate_dummy_mp4(out_path: &std::path::Path) -> bool {
    let status = Command::new(ffmpeg_bin())
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=1:d=15",
            "-c:v",
            "libx264",
            "-g",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "ultrafast",
        ])
        .arg(out_path)
        .status();
    matches!(status, Ok(s) if s.success())
}

fn generate_ass_mkv(out_path: &std::path::Path, ass_text: &str) -> bool {
    let ass_path = out_path.with_extension("tmp.ass");
    std::fs::write(&ass_path, ass_text).unwrap();
    let status = Command::new(ffmpeg_bin())
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x180:rate=24:duration=15",
            "-i",
        ])
        .arg(&ass_path)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "1:s:0",
            "-c:v",
            "libx264",
            "-g",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "ultrafast",
            "-c:s",
            "ass",
            "-metadata:s:s:0",
            "language=eng",
        ])
        .arg(out_path)
        .status();
    let _ = std::fs::remove_file(&ass_path);
    matches!(status, Ok(s) if s.success())
}

async fn setup_library(
    name: &str,
) -> (ScratchDir, TestHarness, String, std::path::PathBuf) {
    let scratch = ScratchDir::new(name);
    let media = scratch.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let h = TestHarness::new_with_media(name, media.clone()).await;
    let (tok, _) = h.complete_setup_and_login().await;
    let body = json!({
        "LibraryOptions": { "PathInfos": [{ "Path": media.to_string_lossy() }] }
    });
    let (st, _) = h
        .json_req(
            http::Method::POST,
            "/Library/VirtualFolders?name=Movies&collectionType=movies&refreshLibrary=false",
            Some(&tok),
            Some(body),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    (scratch, h, tok, media)
}

async fn get_sub(
    h: &TestHarness,
    tok: &str,
    item_id: &str,
    index: i32,
    format: &str,
    query: &str,
) -> (StatusCode, String, String) {
    let uri = if query.is_empty() {
        format!("/Videos/{item_id}/{item_id}/Subtitles/{index}/Stream.{format}")
    } else {
        format!("/Videos/{item_id}/{item_id}/Subtitles/{index}/Stream.{format}?{query}")
    };
    let (st, headers, bytes) = h
        .send(
            Request::builder()
                .uri(&uri)
                .header("X-Emby-Token", tok)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (st, ct, text)
}

async fn first_sub_index(h: &TestHarness, tok: &str, item_id: &str) -> i32 {
    let (st, body) = h
        .json_req(
            http::Method::GET,
            &format!("/Items/{item_id}/PlaybackInfo"),
            Some(tok),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    body["MediaSources"][0]["MediaStreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["Type"] == "Subtitle")
        .expect("subtitle stream")["Index"]
        .as_i64()
        .unwrap() as i32
}

#[tokio::test]
async fn sidecar_ass_preserves_format_styles_and_positions() {
    let (_scratch, h, tok, media) = setup_library("sub_fmt_sidecar_ass").await;
    let video = media.join("feature.mp4");
    let ass = media.join("feature.eng.ass");
    assert!(generate_dummy_mp4(&video));
    std::fs::write(&ass, SAMPLE_ASS).unwrap();
    jf_library::scan_all_libraries(&h.state.db, &h.state.media_dir, jf_library::ScanKind::Manual)
        .await
        .unwrap();
    let canonical = std::fs::canonicalize(&video).unwrap();
    let item = h
        .state
        .db
        .get_item_by_path(&canonical.to_string_lossy())
        .await
        .unwrap()
        .unwrap();
    let idx = first_sub_index(&h, &tok, &item.id).await;

    // Stream.ass preserves original ASS text, styles, and positions
    let (st, ct, body) = get_sub(&h, &tok, &item.id, idx, "ass", "").await;
    assert_eq!(st, StatusCode::OK, "body: {body}");
    assert!(ct.starts_with("text/x-ssa"), "expected text/x-ssa, got {ct}");
    assert!(!body.starts_with("WEBVTT"), "got WebVTT for Stream.ass: {body}");
    assert!(body.contains("[Script Info]"), "{body}");
    assert!(body.contains("[V4+ Styles]"), "{body}");
    assert!(body.contains("Style: TopBanner,"), "{body}");
    assert!(body.contains(r"{\pos(320,60)\c&H0000FF&}TOP BANNER"), "{body}");
    assert!(body.contains(r"{\an2}Hello, styled world!"), "{body}");

    // Case-insensitive Stream.ASS
    let (st, ct, body_upper) = get_sub(&h, &tok, &item.id, idx, "ASS", "").await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.starts_with("text/x-ssa"), "got {ct}");
    assert!(body_upper.contains(r"{\pos(320,60)\c&H0000FF&}TOP BANNER"));

    // Stream.ssa of an ASS track also preserves styles and positions
    let (st, ct, ssa_body) = get_sub(&h, &tok, &item.id, idx, "ssa", "").await;
    assert_eq!(st, StatusCode::OK, "body: {ssa_body}");
    assert!(ct.starts_with("text/x-ssa"), "got {ct}");
    assert!(ssa_body.contains("[V4+ Styles]"), "{ssa_body}");
    assert!(ssa_body.contains(r"{\pos(320,60)\c&H0000FF&}TOP BANNER"), "{ssa_body}");

    // Stream.srt converts to valid SRT
    let (st, ct, srt_body) = get_sub(&h, &tok, &item.id, idx, "srt", "").await;
    assert_eq!(st, StatusCode::OK, "body: {srt_body}");
    assert!(
        ct.starts_with("application/x-subrip"),
        "expected application/x-subrip, got {ct}"
    );
    assert!(!srt_body.starts_with("WEBVTT"), "{srt_body}");
    assert!(srt_body.contains("00:00:01,500 --> 00:00:04,250"), "{srt_body}");
    assert!(srt_body.contains("Hello, styled world!"), "{srt_body}");
    assert!(srt_body.contains("00:00:06,000 --> 00:00:12,500"), "{srt_body}");
    assert!(srt_body.contains("TOP BANNER"), "{srt_body}");
    assert!(!srt_body.contains(r"{\pos"), "{srt_body}");

    // Stream.vtt continues to return sanitized WebVTT
    let (st, ct, vtt_body) = get_sub(&h, &tok, &item.id, idx, "vtt", "").await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.starts_with("text/vtt"), "got {ct}");
    assert!(vtt_body.starts_with("WEBVTT"), "{vtt_body}");
    assert!(vtt_body.contains("00:00:01.500 --> 00:00:04.250"), "{vtt_body}");
    assert!(vtt_body.contains("Hello, styled world!"), "{vtt_body}");
    assert!(!vtt_body.contains(r"{\pos"), "{vtt_body}");
}

#[tokio::test]
async fn sidecar_ssa_preserves_styles_and_positions() {
    let (_scratch, h, tok, media) = setup_library("sub_fmt_sidecar_ssa").await;
    let video = media.join("feature.mp4");
    let ssa = media.join("feature.eng.ssa");
    assert!(generate_dummy_mp4(&video));
    std::fs::write(&ssa, SAMPLE_SSA).unwrap();
    jf_library::scan_all_libraries(&h.state.db, &h.state.media_dir, jf_library::ScanKind::Manual)
        .await
        .unwrap();
    let canonical = std::fs::canonicalize(&video).unwrap();
    let item = h
        .state
        .db
        .get_item_by_path(&canonical.to_string_lossy())
        .await
        .unwrap()
        .unwrap();
    let idx = first_sub_index(&h, &tok, &item.id).await;

    for fmt in ["ssa", "ass"] {
        let (st, ct, body) = get_sub(&h, &tok, &item.id, idx, fmt, "").await;
        assert_eq!(st, StatusCode::OK, "{fmt}: {body}");
        assert!(ct.starts_with("text/x-ssa"), "{fmt}: got {ct}");
        assert!(body.contains("[V4 Styles]"), "{fmt}: {body}");
        assert!(body.contains(r"{\pos(100,50)}Hello from SSA!"), "{fmt}: {body}");
    }
}

#[tokio::test]
async fn embedded_ass_preserves_header_styles_and_positions() {
    let (_scratch, h, tok, media) = setup_library("sub_fmt_embedded_ass").await;
    let mkv = media.join("embedded.mkv");
    assert!(
        generate_ass_mkv(&mkv, SAMPLE_ASS),
        "failed to generate embedded ASS MKV with ffmpeg"
    );
    jf_library::scan_all_libraries(&h.state.db, &h.state.media_dir, jf_library::ScanKind::Manual)
        .await
        .unwrap();
    let canonical = std::fs::canonicalize(&mkv).unwrap();
    let item = h
        .state
        .db
        .get_item_by_path(&canonical.to_string_lossy())
        .await
        .unwrap()
        .unwrap();
    let idx = first_sub_index(&h, &tok, &item.id).await;

    // Stream.ass preserves script info, styles, positions, and Dialogue lines
    let (st, ct, ass_body) = get_sub(&h, &tok, &item.id, idx, "ass", "").await;
    assert_eq!(st, StatusCode::OK, "body: {ass_body}");
    assert!(ct.starts_with("text/x-ssa"), "got {ct}");
    assert!(ass_body.contains("[Script Info]"), "{ass_body}");
    assert!(ass_body.contains("[V4+ Styles]"), "{ass_body}");
    assert!(ass_body.contains("Style: TopBanner,"), "{ass_body}");
    assert!(ass_body.contains("[Events]"), "{ass_body}");
    assert!(
        ass_body.contains(r"Dialogue: 0,0:00:01.50,0:00:04.25,Default,,0,0,0,,{\an2}Hello, styled world!"),
        "{ass_body}"
    );
    assert!(
        ass_body.contains(r"Dialogue: 0,0:00:06.00,0:00:12.50,TopBanner,,0,0,0,,{\pos(320,60)\c&H0000FF&}TOP BANNER"),
        "{ass_body}"
    );

    // Stream.ssa also returns ASS/SSA text
    let (st, ct, ssa_body) = get_sub(&h, &tok, &item.id, idx, "ssa", "").await;
    assert_eq!(st, StatusCode::OK, "body: {ssa_body}");
    assert!(ct.starts_with("text/x-ssa"), "got {ct}");
    assert!(ssa_body.contains("[V4+ Styles]"), "{ssa_body}");
    assert!(ssa_body.contains(r"{\pos(320,60)\c&H0000FF&}TOP BANNER"), "{ssa_body}");

    // Stream.srt returns valid SRT
    let (st, ct, srt_body) = get_sub(&h, &tok, &item.id, idx, "srt", "").await;
    assert_eq!(st, StatusCode::OK, "body: {srt_body}");
    assert!(ct.starts_with("application/x-subrip"), "got {ct}");
    assert!(srt_body.contains("00:00:01,500 --> 00:00:04,250"), "{srt_body}");
    assert!(srt_body.contains("TOP BANNER"), "{srt_body}");

    // Stream.vtt returns sanitized WebVTT
    let (st, ct, vtt_body) = get_sub(&h, &tok, &item.id, idx, "vtt", "").await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.starts_with("text/vtt"), "got {ct}");
    assert!(vtt_body.starts_with("WEBVTT"), "{vtt_body}");
    assert!(vtt_body.contains("Hello, styled world!"), "{vtt_body}");
    assert!(!vtt_body.contains(r"{\pos"), "{vtt_body}");

    // Shifting embedded ASS with offsetSeconds
    let (st, _, shifted) = get_sub(&h, &tok, &item.id, idx, "ass", "offsetSeconds=-5").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!shifted.contains("Hello, styled world!"), "{shifted}");
    assert!(
        shifted.contains(r"Dialogue: 0,0:00:01.00,0:00:07.50,TopBanner,,0,0,0,,{\pos(320,60)\c&H0000FF&}TOP BANNER"),
        "{shifted}"
    );
}

#[tokio::test]
async fn offset_shifts_timestamps_in_every_format() {
    let (_scratch, h, tok, media) = setup_library("sub_fmt_offset").await;
    let video = media.join("feature.mp4");
    assert!(generate_dummy_mp4(&video));
    std::fs::write(media.join("feature.eng.ass"), SAMPLE_ASS).unwrap();
    jf_library::scan_all_libraries(&h.state.db, &h.state.media_dir, jf_library::ScanKind::Manual)
        .await
        .unwrap();
    let canonical = std::fs::canonicalize(&video).unwrap();
    let item = h
        .state
        .db
        .get_item_by_path(&canonical.to_string_lossy())
        .await
        .unwrap()
        .unwrap();
    let idx = first_sub_index(&h, &tok, &item.id).await;

    // Negative offsetSeconds moves cues earlier (like seeking forward by 3.0s)
    // Cue 1 (1.50..4.25) -> clamped (0.00..1.25)
    // Cue 2 (6.00..12.50) -> (3.00..9.50)
    let (st, _, ass_s) = get_sub(&h, &tok, &item.id, idx, "ass", "offsetSeconds=-3").await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        ass_s.contains(r"Dialogue: 0,0:00:00.00,0:00:01.25,Default,,0,0,0,,{\an2}Hello, styled world!"),
        "{ass_s}"
    );
    assert!(
        ass_s.contains(r"Dialogue: 0,0:00:03.00,0:00:09.50,TopBanner,,0,0,0,,{\pos(320,60)\c&H0000FF&}TOP BANNER"),
        "{ass_s}"
    );

    let (st, _, srt_s) = get_sub(&h, &tok, &item.id, idx, "srt", "offsetSeconds=-3").await;
    assert_eq!(st, StatusCode::OK);
    assert!(srt_s.contains("00:00:00,000 --> 00:00:01,250"), "{srt_s}");
    assert!(srt_s.contains("00:00:03,000 --> 00:00:09,500"), "{srt_s}");

    let (st, _, vtt_s) = get_sub(&h, &tok, &item.id, idx, "vtt", "offsetSeconds=-3").await;
    assert_eq!(st, StatusCode::OK);
    assert!(vtt_s.contains("00:00:00.000 --> 00:00:01.250"), "{vtt_s}");
    assert!(vtt_s.contains("00:00:03.000 --> 00:00:09.500"), "{vtt_s}");

    // Seeking past cue 1 drops it and renumbers SRT starting at 1
    let (st, _, ass_drop) = get_sub(&h, &tok, &item.id, idx, "ass", "offsetSeconds=-5").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!ass_drop.contains("Hello, styled world!"), "{ass_drop}");
    assert!(ass_drop.contains("0:00:01.00,0:00:07.50"), "{ass_drop}");

    let (st, _, srt_drop) = get_sub(&h, &tok, &item.id, idx, "srt", "offsetSeconds=-5").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!srt_drop.contains("Hello, styled world!"), "{srt_drop}");
    assert!(srt_drop.starts_with("1\n00:00:01,000 --> 00:00:07,500\n"), "{srt_drop}");

    // startTimeTicks shifts forward (5s = 50_000_000 ticks)
    let (st, _, ass_tick) = get_sub(&h, &tok, &item.id, idx, "ass", "startTimeTicks=50000000").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!ass_tick.contains("Hello, styled world!"), "{ass_tick}");
    assert!(ass_tick.contains("0:00:01.00,0:00:07.50"), "{ass_tick}");

    // startPositionTicks alias also works across formats
    let (st, _, srt_tick) =
        get_sub(&h, &tok, &item.id, idx, "srt", "startPositionTicks=50000000").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!srt_tick.contains("Hello, styled world!"), "{srt_tick}");
    assert!(srt_tick.contains("00:00:01,000 --> 00:00:07,500"), "{srt_tick}");

    // Invalid offsetSeconds returns 400
    let (st, _, _) = get_sub(&h, &tok, &item.id, idx, "ass", "offsetSeconds=NaN").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unsupported_and_unconvertible_formats_return_4xx() {
    let (_scratch, h, tok, media) = setup_library("sub_fmt_unsupported").await;
    let video = media.join("feature.mp4");
    assert!(generate_dummy_mp4(&video));
    std::fs::write(media.join("feature.eng.srt"), SAMPLE_SRT).unwrap();
    std::fs::write(media.join("feature.fra.vtt"), SAMPLE_VTT).unwrap();
    jf_library::scan_all_libraries(&h.state.db, &h.state.media_dir, jf_library::ScanKind::Manual)
        .await
        .unwrap();
    let canonical = std::fs::canonicalize(&video).unwrap();
    let item = h
        .state
        .db
        .get_item_by_path(&canonical.to_string_lossy())
        .await
        .unwrap()
        .unwrap();
    let srt_idx = first_sub_index(&h, &tok, &item.id).await;
    let vtt_idx = srt_idx + 1;

    // SRT served as SRT keeps original format and Content-Type
    let (st, ct, srt_body) = get_sub(&h, &tok, &item.id, srt_idx, "srt", "").await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.starts_with("application/x-subrip"), "got {ct}");
    assert!(srt_body.contains("00:00:02,000 --> 00:00:05,500"), "{srt_body}");

    // SRT shifted with offsetSeconds
    let (st, _, srt_shifted) = get_sub(&h, &tok, &item.id, srt_idx, "srt", "offsetSeconds=1.5").await;
    assert_eq!(st, StatusCode::OK);
    assert!(srt_shifted.contains("00:00:03,500 --> 00:00:07,000"), "{srt_shifted}");

    // VTT served as VTT still strips STYLE/REGION blocks
    let (st, ct, vtt_body) = get_sub(&h, &tok, &item.id, vtt_idx, "vtt", "").await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.starts_with("text/vtt"), "got {ct}");
    assert!(!vtt_body.contains("STYLE"), "{vtt_body}");
    assert!(!vtt_body.contains("REGION"), "{vtt_body}");
    assert!(vtt_body.contains("First VTT line"), "{vtt_body}");

    // VTT served as SRT converts cleanly and strips STYLE/REGION
    let (st, ct, vtt_as_srt) = get_sub(&h, &tok, &item.id, vtt_idx, "srt", "").await;
    assert_eq!(st, StatusCode::OK);
    assert!(ct.starts_with("application/x-subrip"), "got {ct}");
    assert!(!vtt_as_srt.contains("STYLE"), "{vtt_as_srt}");
    assert!(!vtt_as_srt.contains("WEBVTT"), "{vtt_as_srt}");
    assert!(vtt_as_srt.contains("00:00:01,000 --> 00:00:04,500"), "{vtt_as_srt}");

    // Completely unsupported requested formats return 4xx, never WebVTT
    for bad_fmt in ["xyz", "sup", "pgssub", "vobsub", "json"] {
        let (st, _, body) = get_sub(&h, &tok, &item.id, srt_idx, bad_fmt, "").await;
        assert!(
            st.is_client_error(),
            "expected 4xx for Stream.{bad_fmt}, got {st}: {body}"
        );
        assert!(!body.starts_with("WEBVTT"), "Stream.{bad_fmt} returned WebVTT");
    }

    // Cannot convert SRT/VTT to ASS/SSA without losing format fidelity -> clear 4xx
    for (idx, fmt) in [(srt_idx, "ass"), (srt_idx, "ssa"), (vtt_idx, "ass")] {
        let (st, _, body) = get_sub(&h, &tok, &item.id, idx, fmt, "").await;
        assert!(
            st.is_client_error(),
            "expected 4xx for track {idx} as Stream.{fmt}, got {st}: {body}"
        );
        assert!(!body.starts_with("WEBVTT"), "returned WebVTT");
    }
}
