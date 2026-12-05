pub mod keyframes;
pub mod probe;
pub mod stream;
pub mod subtitles;
pub mod transcode;

pub use keyframes::{extract_keyframes, KeyframeData};
pub use probe::{ensure_ffmpeg_init, probe_file, ProbeResult};
pub use stream::{content_type_for_path, parse_range_header, stream_file, ByteRange, StreamError};
pub use subtitles::{
    convert_srt_to_vtt, discover_external_subtitles, extract_embedded_subtitle_vtt,
    load_external_subtitle_vtt, resolve_actual_start_secs, shift_vtt_timestamps, ExternalSubtitle,
    SubtitleError,
};
pub use transcode::{
    build_master_playlist, compute_image_resize_dimensions, extract_thumbnail_jpeg,
    resize_image_jpeg, start_fmp4_stream, HlsParams, HwAccel, TranscodeError, TranscodeManager,
};
