use std::path::{Path, PathBuf};
use std::process::Command;

use jf_media::input::open_input;
use jf_media::{
    extract_embedded_subtitle_vtt, extract_keyframes, extract_thumbnail_jpeg, probe_file,
    resize_image_jpeg, HlsParams, HwAccel, TranscodeManager,
};

#[tokio::test]
async fn real_mkv_eac3_probe_keyframes_thumb_sub_fmp4_and_hls() {
    let dir = std::env::temp_dir().join(format!("jf-native-e2e-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let mkv_path = dir.join("sample.mkv");
    let srt_path = dir.join("sub.srt");
    std::fs::write(&srt_path, "1\n00:00:00,500 --> 00:00:02,500\nNative libav subtitle\n").unwrap();

    // Generate a 3s MKV fixture with H.264 + EAC3 5.1 + SubRip
    let status = Command::new("/opt/homebrew/bin/ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=3:size=1280x720:rate=24",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=3:sample_rate=48000",
            "-i",
        ])
        .arg(&srt_path)
        .args([
            "-map", "0:v", "-map", "1:a", "-map", "2:s", "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-c:a", "eac3", "-ac", "6", "-c:s", "srt",
        ])
        .arg(&mkv_path)
        .status()
        .expect("failed to generate test fixture");
    assert!(status.success());

    // 1. Native probe
    let probed = probe_file(&mkv_path).await.expect("probe_file failed");
    assert_eq!(probed.container.as_deref(), Some("matroska"));
    assert!(probed.runtime_ticks.unwrap_or(0) > 20_000_000);

    // 2. Native keyframes
    let kf = extract_keyframes(&mkv_path).await.expect("extract_keyframes failed");
    assert!(!kf.keyframe_ticks.is_empty());

    // 3. Native JPEG thumbnail
    let thumb = dir.join("thumb.jpg");
    assert!(extract_thumbnail_jpeg(&mkv_path, &thumb).await);
    assert!(std::fs::read(&thumb).unwrap().starts_with(&[0xFF, 0xD8]));

    // 4. Native embedded subtitle -> WebVTT
    let vtt = extract_embedded_subtitle_vtt(&mkv_path, 2).await.unwrap();
    assert!(vtt.contains("WEBVTT") && vtt.contains("Native libav subtitle"));

    // 5. Native fMP4 remux (H.264 copy + EAC3 -> AAC stereo)
    let mgr = TranscodeManager::new(dir.join("hls"), HwAccel::None);
    let mut rx = mgr
        .start_fmp4_stream("", &mkv_path, true, HwAccel::None, None, None, None, None)
        .await
        .unwrap();
    let mut remux_bytes = Vec::new();
    while let Some(chunk) = rx.recv().await {
        remux_bytes.extend_from_slice(&chunk.unwrap());
    }
    let out_remux = dir.join("remux.mp4");
    std::fs::write(&out_remux, &remux_bytes).unwrap();
    let pr = probe_file(&out_remux).await.unwrap();
    assert!(pr.streams.iter().any(|s| s.codec.as_deref() == Some("h264")));
    assert!(pr.streams.iter().any(|s| s.codec.as_deref() == Some("aac")));

    // 6. Native fMP4 transcode (720p -> 480p) with VideoToolbox fallback + seek
    let mut rx2 = mgr
        .start_fmp4_stream(
            "",
            &mkv_path,
            false,
            HwAccel::VideoToolbox,
            Some(1.0),
            Some(480),
            Some(1_500_000),
            None,
        )
        .await
        .unwrap();
    let mut trans_bytes = Vec::new();
    while let Some(chunk) = rx2.recv().await {
        trans_bytes.extend_from_slice(&chunk.unwrap());
    }
    let out_trans = dir.join("trans480.mp4");
    std::fs::write(&out_trans, &trans_bytes).unwrap();
    let pt = probe_file(&out_trans).await.unwrap();
    assert!(pt.streams.iter().any(|s| s.height == Some(480)));
    assert!(pt.streams.iter().any(|s| s.codec.as_deref() == Some("aac")));

    // 7. Native HLS muxer
    let session_dir = mgr
        .ensure_hls_session("sess1", &mkv_path, &HlsParams::default())
        .await
        .expect("native HLS session failed");
    assert!(session_dir.join("main.m3u8").is_file());
    mgr.cleanup_all().await;

    let _ = std::fs::remove_dir_all(PathBuf::from(&dir));
}

#[tokio::test]
async fn fmp4_selects_requested_audio_stream_index() {
    let dir = std::env::temp_dir().join(format!("jf-audio-sel-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let mkv_path = dir.join("dual_audio.mkv");

    // Stream 0: H.264 video
    // Stream 1: Japanese audio (440 Hz tone)
    // Stream 2: English audio (silence -> dramatically smaller AAC payload)
    let status = Command::new("/opt/homebrew/bin/ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2:size=320x240:rate=24",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2:sample_rate=48000",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=channel_layout=stereo:sample_rate=48000",
            "-t",
            "2",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-metadata:s:a:0",
            "language=jpn",
            "-metadata:s:a:1",
            "language=eng",
        ])
        .arg(&mkv_path)
        .status()
        .expect("failed to generate dual-audio fixture");
    assert!(status.success());

    let probed = probe_file(&mkv_path).await.expect("probe dual_audio.mkv");
    let audio_streams: Vec<_> = probed
        .streams
        .iter()
        .filter(|s| s.stream_type == "Audio")
        .collect();
    assert_eq!(audio_streams.len(), 2);
    let idx_jpn = audio_streams[0].index as usize;
    let idx_eng = audio_streams[1].index as usize;
    assert_ne!(idx_jpn, idx_eng);

    let mgr = TranscodeManager::new(dir.join("transcodes"), HwAccel::None);
    let mut rx_jpn = mgr
        .start_fmp4_stream(
            "",
            &mkv_path,
            true,
            HwAccel::None,
            None,
            None,
            None,
            Some(idx_jpn),
        )
        .await
        .unwrap();
    let mut bytes_jpn = Vec::new();
    while let Some(chunk) = rx_jpn.recv().await {
        bytes_jpn.extend_from_slice(&chunk.unwrap());
    }

    let mut rx_eng = mgr
        .start_fmp4_stream(
            "",
            &mkv_path,
            true,
            HwAccel::None,
            None,
            None,
            None,
            Some(idx_eng),
        )
        .await
        .unwrap();
    let mut bytes_eng = Vec::new();
    while let Some(chunk) = rx_eng.recv().await {
        bytes_eng.extend_from_slice(&chunk.unwrap());
    }

    assert!(!bytes_jpn.is_empty() && !bytes_eng.is_empty());
    // 440Hz sine AAC track encodes to noticeably more bytes than pure digital silence
    assert!(
        bytes_jpn.len() > bytes_eng.len() + 2000,
        "expected distinct audio tracks to be muxed (jpn={} bytes vs eng={} bytes)",
        bytes_jpn.len(),
        bytes_eng.len()
    );

    let _ = std::fs::remove_dir_all(PathBuf::from(&dir));
}

#[tokio::test]
async fn fmp4_remuxes_hevc_with_hvc1_tag() {
    let dir = std::env::temp_dir().join(format!("jf-hevc-remux-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let mkv_path = dir.join("hevc_sample.mkv");

    let status = Command::new("/opt/homebrew/bin/ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2:size=640x360:rate=24",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2:sample_rate=48000",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "eac3",
        ])
        .arg(&mkv_path)
        .status()
        .expect("failed to generate HEVC fixture");
    assert!(status.success());

    // Remux HEVC video directly (copy_video = true) + transcode EAC3 -> AAC
    let mgr = TranscodeManager::new(dir.join("transcodes"), HwAccel::None);
    let mut rx = mgr
        .start_fmp4_stream("", &mkv_path, true, HwAccel::None, None, None, None, None)
        .await
        .unwrap();
    let mut out_bytes = Vec::new();
    while let Some(chunk) = rx.recv().await {
        out_bytes.extend_from_slice(&chunk.unwrap());
    }
    let out_mp4 = dir.join("hevc_remux.mp4");
    std::fs::write(&out_mp4, &out_bytes).unwrap();

    // Must contain `hvc1` FourCC box for Safari & Chrome native HEVC playback
    assert!(
        out_bytes.windows(4).any(|w| w == b"hvc1"),
        "expected hvc1 box in remuxed HEVC fMP4"
    );
    let probed = probe_file(&out_mp4).await.expect("probe hevc_remux.mp4");
    assert!(probed.streams.iter().any(|s| s.codec.as_deref() == Some("hevc")));
    assert!(probed.streams.iter().any(|s| s.codec.as_deref() == Some("aac")));

    let _ = std::fs::remove_dir_all(PathBuf::from(&dir));
}

#[tokio::test]
async fn hls_segments_are_independently_decodable_for_h264_remux_and_hevc_transcode() {
    let dir = std::env::temp_dir().join(format!("jf-hls-safari-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let h264_mkv = dir.join("h264_eac3.mkv");
    let hevc_mkv = dir.join("hevc_eac3.mkv");

    // 1. Generate 7s H.264 + EAC3 MKV (so HLS creates multiple segments + supports seeking)
    let st1 = Command::new("/opt/homebrew/bin/ffmpeg")
        .args([
            "-y", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc=duration=7:size=640x360:rate=24",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=7:sample_rate=48000",
            "-map", "0:v", "-map", "1:a",
            "-c:v", "libx264", "-g", "48", "-keyint_min", "48", "-sc_threshold", "0", "-pix_fmt", "yuv420p",
            "-c:a", "eac3", "-ac", "6",
        ])
        .arg(&h264_mkv)
        .status()
        .expect("generate h264 fixture");
    assert!(st1.success());

    // 2. Generate 7s HEVC + EAC3 MKV (forces libx264 transcode in HLS)
    let st2 = Command::new("/opt/homebrew/bin/ffmpeg")
        .args([
            "-y", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc=duration=7:size=640x360:rate=24",
            "-f", "lavfi", "-i", "sine=frequency=660:duration=7:sample_rate=48000",
            "-map", "0:v", "-map", "1:a",
            "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
            "-c:a", "eac3",
        ])
        .arg(&hevc_mkv)
        .status()
        .expect("generate hevc fixture");
    assert!(st2.success());

    let mgr = TranscodeManager::new(dir.join("hls"), HwAccel::None);

    // Case A: H.264 MKV remuxed to HLS with seek to 2.0s (exercises AVCC->Annex-B + A/V rebasing)
    let remux_params = HlsParams {
        max_height: None,
        start_time_secs: Some(2.0),
        segment_seconds: 2,
        ..HlsParams::default()
    };
    let remux_dir = mgr
        .ensure_hls_session("safari-h264-remux", &h264_mkv, &remux_params)
        .await
        .expect("HLS H.264 remux failed");
    // Wait briefly for full short clip to finish writing #EXT-X-ENDLIST
    for _ in 0..50 {
        let m3u8 = std::fs::read_to_string(remux_dir.join("main.m3u8")).unwrap_or_default();
        if m3u8.contains("#EXT-X-ENDLIST") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let remux_m3u8 = std::fs::read_to_string(remux_dir.join("main.m3u8")).unwrap();
    assert!(remux_m3u8.contains("#EXT-X-INDEPENDENT-SEGMENTS"));
    assert!(remux_m3u8.contains("seg_00000.ts"));

    // Independently decode every generated .ts segment with ffmpeg -v error (verifies Annex-B SPS/PPS + ADTS AAC)
    let remux_segs: Vec<String> = remux_m3u8
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#') && l.ends_with(".ts"))
        .map(str::to_string)
        .collect();
    assert!(!remux_segs.is_empty());
    for seg in &remux_segs {
        let seg_path = remux_dir.join(seg);
        let probe = probe_file(&seg_path).await.expect("probe remux segment");
        assert!(probe.streams.iter().any(|s| s.codec.as_deref() == Some("h264")));
        assert!(probe.streams.iter().any(|s| s.codec.as_deref() == Some("aac")));
        let out = Command::new("/opt/homebrew/bin/ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&seg_path)
            .args(["-f", "null", "-"])
            .output()
            .expect("decode remux segment");
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "remux segment {seg} decode errors: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Case B: HEVC MKV transcoded to H.264 HLS (verifies global_header=false repeats SPS/PPS on every segment!)
    let trans_params = HlsParams {
        max_height: None,
        segment_seconds: 2,
        ..HlsParams::default()
    };
    let trans_dir = mgr
        .ensure_hls_session("safari-hevc-transcode", &hevc_mkv, &trans_params)
        .await
        .expect("HLS HEVC transcode failed");
    for _ in 0..80 {
        let m3u8 = std::fs::read_to_string(trans_dir.join("main.m3u8")).unwrap_or_default();
        if m3u8.contains("#EXT-X-ENDLIST") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let trans_m3u8 = std::fs::read_to_string(trans_dir.join("main.m3u8")).unwrap();
    let trans_segs: Vec<String> = trans_m3u8
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#') && l.ends_with(".ts"))
        .map(str::to_string)
        .collect();
    assert!(
        trans_segs.len() >= 2,
        "expected >=2 HLS segments for 7s HEVC clip, got: {trans_m3u8}"
    );
    for seg in &trans_segs {
        let seg_path = trans_dir.join(seg);
        let probe = probe_file(&seg_path).await.expect("probe transcode segment");
        assert!(probe.streams.iter().any(|s| s.codec.as_deref() == Some("h264")));
        assert!(probe.streams.iter().any(|s| s.codec.as_deref() == Some("aac")));
        let out = Command::new("/opt/homebrew/bin/ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&seg_path)
            .args(["-f", "null", "-"])
            .output()
            .expect("decode transcode segment");
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "transcode segment {seg} decode errors: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    mgr.cleanup_all().await;
    let _ = std::fs::remove_dir_all(PathBuf::from(&dir));
}

/// Returns `(codec_name, channels, duration_secs)` of the first audio stream as reported by
/// ffprobe. The duration is the sum of the audio packet durations, which is also reliable for
/// fragmented MP4 (whose header carries no duration).
fn ffprobe_audio(path: &Path) -> (String, u32, f64) {
    let stream = Command::new("/opt/homebrew/bin/ffprobe")
        .args([
            "-v", "error", "-select_streams", "a:0",
            "-show_entries", "stream=codec_name,channels",
            "-of", "default=noprint_wrappers=1",
        ])
        .arg(path)
        .output()
        .expect("run ffprobe (stream)");
    assert!(stream.status.success(), "ffprobe failed: {}", String::from_utf8_lossy(&stream.stderr));
    let stream = String::from_utf8_lossy(&stream.stdout).into_owned();
    let field = |key: &str| {
        stream
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("ffprobe reported no audio {key} for {}: {stream}", path.display()))
            .trim()
            .to_string()
    };
    let codec = field("codec_name");
    let channels = field("channels").parse().expect("channels is a number");

    let packets = Command::new("/opt/homebrew/bin/ffprobe")
        .args([
            "-v", "error", "-select_streams", "a:0",
            "-show_entries", "packet=duration_time",
            "-of", "csv=print_section=0",
        ])
        .arg(path)
        .output()
        .expect("run ffprobe (packets)");
    assert!(packets.status.success());
    let duration = String::from_utf8_lossy(&packets.stdout)
        .lines()
        .filter_map(|l| l.trim().trim_end_matches(',').parse::<f64>().ok())
        .sum();
    (codec, channels, duration)
}

#[tokio::test]
async fn fmp4_survives_ac3_layout_change_mid_stream() {
    let dir = std::env::temp_dir().join(format!("jf-layout-change-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();

    // a.ts: 3 s H.264 + AC-3 5.1, b.ts: 3 s H.264 + AC-3 stereo. Both use the default MPEG-TS
    // PIDs, so their concatenation is one stream whose audio layout drops from 5.1 to 2.0 mid-way
    // (as broadcast AC-3 does between programmes).
    for (name, channels) in [("a.ts", "6"), ("b.ts", "2")] {
        let status = Command::new("/opt/homebrew/bin/ffmpeg")
            .args([
                "-y", "-loglevel", "error",
                "-f", "lavfi", "-i", "testsrc=duration=3:size=320x240:rate=24",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=3:sample_rate=48000",
                "-map", "0:v", "-map", "1:a",
                "-c:v", "libx264", "-pix_fmt", "yuv420p",
                "-c:a", "ac3", "-ac", channels,
            ])
            .arg(dir.join(name))
            .status()
            .expect("generate AC-3 TS fixture");
        assert!(status.success());
    }
    let mut joined = std::fs::read(dir.join("a.ts")).unwrap();
    joined.extend_from_slice(&std::fs::read(dir.join("b.ts")).unwrap());
    let ts_path = dir.join("layout-change.ts");
    std::fs::write(&ts_path, &joined).unwrap();

    let mgr = TranscodeManager::new(dir.join("transcodes"), HwAccel::None);
    let mut rx = mgr
        .start_fmp4_stream("", &ts_path, true, HwAccel::None, None, None, None, None)
        .await
        .unwrap();
    let mut out_bytes = Vec::new();
    while let Some(chunk) = rx.recv().await {
        out_bytes.extend_from_slice(&chunk.expect("fMP4 stream yielded an error item"));
    }
    assert!(!out_bytes.is_empty(), "fMP4 stream produced no bytes");

    let out_mp4 = dir.join("layout-change.mp4");
    std::fs::write(&out_mp4, &out_bytes).unwrap();
    let (codec, channels, duration) = ffprobe_audio(&out_mp4);
    assert_eq!(codec, "aac");
    assert_eq!(channels, 2);
    assert!(duration >= 5.5, "expected >= 5.5 s of audio across the layout change, got {duration} s");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn hls_transcodes_ten_channel_opus() {
    let dir = std::env::temp_dir().join(format!("jf-ten-channel-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let mkv_path = dir.join("ten-channel.mkv");

    // Opus mapping family 255 carries 10 discrete channels with no defined layout. Planar audio
    // with more than 8 channels keeps the extra planes only in `extended_data`.
    let status = Command::new("/opt/homebrew/bin/ffmpeg")
        .args([
            "-y", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc=duration=3:size=320x240:rate=24",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=3:sample_rate=48000",
            "-map", "0:v", "-map", "1:a",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            "-c:a", "libopus", "-ac", "10", "-mapping_family", "255",
        ])
        .arg(&mkv_path)
        .status()
        .expect("generate 10-channel Opus fixture");
    assert!(status.success());
    let (src_codec, src_channels, _) = ffprobe_audio(&mkv_path);
    assert_eq!((src_codec.as_str(), src_channels), ("opus", 10), "fixture is not 10-channel Opus");

    let mgr = TranscodeManager::new(dir.join("hls"), HwAccel::None);
    let params = HlsParams {
        max_height: None,
        segment_seconds: 2,
        ..HlsParams::default()
    };
    let session_dir = mgr
        .ensure_hls_session("ten-channel-opus", &mkv_path, &params)
        .await
        .expect("HLS session for 10-channel Opus failed");
    let mut m3u8 = String::new();
    for _ in 0..200 {
        m3u8 = std::fs::read_to_string(session_dir.join("main.m3u8")).unwrap_or_default();
        if m3u8.contains("#EXT-X-ENDLIST") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(m3u8.contains("#EXT-X-ENDLIST"), "HLS transcode did not finish: {m3u8}");

    let first_seg = m3u8
        .lines()
        .map(str::trim)
        .find(|l| !l.starts_with('#') && l.ends_with(".ts"))
        .expect("playlist lists no segment");
    let (codec, channels, _) = ffprobe_audio(&session_dir.join(first_seg));
    assert_eq!(codec, "aac");
    assert_eq!(channels, 2);

    mgr.cleanup_all().await;
    let _ = std::fs::remove_dir_all(&dir);
}

fn ff(args: &[&str]) {
    let status = Command::new("/opt/homebrew/bin/ffmpeg")
        .args(["-y", "-loglevel", "error"])
        .args(args)
        .status()
        .expect("failed to run ffmpeg");
    assert!(status.success(), "ffmpeg failed: {args:?}");
}

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("jf-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const TESTSRC: [&str; 4] = ["-f", "lavfi", "-i", "testsrc=duration=1:size=160x120:rate=10"];

#[test]
fn open_input_rejects_hls_playlist() {
    jf_media::ensure_ffmpeg_init();
    let dir = tmp_dir("hls-reject");
    let mkv = dir.join("a.mkv");
    let mut args = TESTSRC.to_vec();
    args.push(mkv.to_str().unwrap());
    ff(&args);
    let m3u8 = dir.join("list.m3u8");
    std::fs::write(
        &m3u8,
        format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXTINF:1.0,\n{}\n#EXT-X-ENDLIST\n",
            mkv.display()
        ),
    )
    .unwrap();
    assert!(open_input(&m3u8).is_err());
    assert!(open_input(&mkv).is_ok());
}

#[test]
fn open_input_rejects_concat_script() {
    jf_media::ensure_ffmpeg_init();
    let dir = tmp_dir("concat-reject");
    let mkv = dir.join("a.mkv");
    let mut args = TESTSRC.to_vec();
    args.push(mkv.to_str().unwrap());
    ff(&args);
    let script = dir.join("list.ffconcat");
    std::fs::write(&script, format!("ffconcat version 1.0\nfile '{}'\n", mkv.display())).unwrap();
    assert!(open_input(&script).is_err());
}

#[test]
fn open_input_accepts_fixture_formats() {
    jf_media::ensure_ffmpeg_init();
    let dir = tmp_dir("accept");
    let mut files = Vec::new();
    for name in ["a.mkv", "a.mp4", "a.ts"] {
        let p = dir.join(name);
        let mut args = TESTSRC.to_vec();
        args.extend(["-pix_fmt", "yuv420p", p.to_str().unwrap()]);
        ff(&args);
        files.push(p);
    }
    for name in ["a.jpg", "a.png", "a.tif"] {
        let p = dir.join(name);
        ff(&["-f", "lavfi", "-i", "testsrc=size=160x120", "-frames:v", "1", p.to_str().unwrap()]);
        files.push(p);
    }
    // Less common containers, each made with an encoder every FFmpeg build has.
    let video = |rate: &str, size: &str| format!("testsrc=duration=1:size={size}:rate={rate}");
    for (name, input, codec) in [
        ("a.nut", video("10", "160x120"), ["-c:v", "ffv1"]),
        ("a.mxf", video("25", "160x120"), ["-c:v", "mpeg2video"]),
        ("a.wtv", video("10", "160x120"), ["-c:v", "mpeg2video"]),
        ("a.m2v", video("10", "160x120"), ["-c:v", "mpeg2video"]),
        ("a.rm", video("10", "160x128"), ["-c:v", "rv10"]),
        ("a.dv", video("25", "720x576"), ["-c:v", "dvvideo"]),
        ("a.tta", "sine=duration=1".to_string(), ["-c:a", "tta"]),
        ("a.caf", "sine=duration=1".to_string(), ["-c:a", "pcm_s16le"]),
    ] {
        let p = dir.join(name);
        let mut args = vec!["-f", "lavfi", "-i", &input];
        args.extend(codec);
        if codec[0] == "-c:v" {
            args.extend(["-pix_fmt", "yuv420p"]);
        }
        args.push(p.to_str().unwrap());
        ff(&args);
        files.push(p);
    }
    for f in files {
        assert!(open_input(&f).is_ok(), "{} rejected", f.display());
    }
}

#[tokio::test]
async fn resize_rejects_oversized_image() {
    jf_media::ensure_ffmpeg_init();
    let dir = tmp_dir("oversize");
    let png = dir.join("huge.png");
    ff(&["-f", "lavfi", "-i", "color=s=10000x10000", "-frames:v", "1", "-compression_level", "0", png.to_str().unwrap()]);
    let start = std::time::Instant::now();
    let out = resize_image_jpeg(&png, &dir.join("out.jpg"), Some(200), Some(200), None).await;
    assert!(out.is_none());
    assert!(start.elapsed() < std::time::Duration::from_secs(2), "took {:?}", start.elapsed());
}
