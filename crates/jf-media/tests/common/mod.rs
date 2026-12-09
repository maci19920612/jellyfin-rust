//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::path::Path;

/// FFmpeg's `ffmpeg` tool, for making fixtures: Homebrew's where it is installed, otherwise
/// the one on `PATH`.
pub fn ffmpeg() -> &'static str {
    homebrew_or_path("/opt/homebrew/bin/ffmpeg", "ffmpeg")
}

/// FFmpeg's `ffprobe` tool, found the same way as [`ffmpeg`].
pub fn ffprobe() -> &'static str {
    homebrew_or_path("/opt/homebrew/bin/ffprobe", "ffprobe")
}

fn homebrew_or_path(homebrew: &'static str, name: &'static str) -> &'static str {
    if Path::new(homebrew).exists() {
        homebrew
    } else {
        name
    }
}
