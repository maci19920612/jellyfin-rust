use std::path::Path;

use axum::body::Body;
use axum::response::{IntoResponse, Response};
use http::{header, HeaderMap, StatusCode};
use thiserror::Error;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

#[derive(Debug, Error)]
pub enum StreamError {
    #[error("file not found")]
    NotFound,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl IntoResponse for StreamError {
    fn into_response(self) -> Response {
        match self {
            StreamError::NotFound => (StatusCode::NOT_FOUND, "Media file not found").into_response(),
            StreamError::Io(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "Failed to read media file").into_response()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

pub fn parse_range_header(range_header: &str, file_size: u64) -> Option<ByteRange> {
    if file_size == 0 {
        return None;
    }
    let spec = range_header
        .trim()
        .strip_prefix("bytes=")?
        .split(',')
        .next()?
        .trim();
    let (start_s, end_s) = spec.split_once('-')?;

    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        Some(ByteRange {
            start: file_size.saturating_sub(suffix),
            end: file_size - 1,
        })
    } else {
        let start: u64 = start_s.parse().ok()?;
        if start >= file_size {
            return None;
        }
        let end = if end_s.is_empty() {
            file_size - 1
        } else {
            let parsed_end: u64 = end_s.parse().ok()?;
            if parsed_end < start {
                return None;
            }
            parsed_end.min(file_size - 1)
        };
        Some(ByteRange { start, end })
    }
}

pub fn content_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("mkv") => "video/x-matroska",
        Some("mp4") | Some("m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("avi") => "video/x-msvideo",
        Some("mov") => "video/quicktime",
        Some("ts") | Some("m2ts") => "video/mp2t",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("m4a") | Some("aac") => "audio/mp4",
        Some("ogg") | Some("opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}

pub async fn stream_file(path: &Path, request_headers: &HeaderMap) -> Result<Response, StreamError> {
    let mut file = File::open(path).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            StreamError::NotFound
        } else {
            StreamError::Io(e)
        }
    })?;
    let file_size = file.metadata().await?.len();
    let content_type = content_type_for_path(path);

    if let Some(range_val) = request_headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
    {
        match parse_range_header(range_val, file_size) {
            Some(range) => {
                let length = range.end - range.start + 1;
                file.seek(SeekFrom::Start(range.start)).await?;
                let limited = file.take(length);
                let body = Body::from_stream(ReaderStream::new(limited));
                return Ok(Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_TYPE, content_type)
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(header::CONTENT_LENGTH, length.to_string())
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {}-{}/{}", range.start, range.end, file_size),
                    )
                    .body(body)
                    .unwrap());
            }
            None => {
                return Ok(Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{file_size}"))
                    .body(Body::empty())
                    .unwrap());
            }
        }
    }

    let body = Body::from_stream(ReaderStream::new(file));
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, file_size.to_string())
        .body(body)
        .unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ranges() {
        assert_eq!(parse_range_header("bytes=0-99", 1000), Some(ByteRange { start: 0, end: 99 }));
        assert_eq!(parse_range_header("bytes=500-", 1000), Some(ByteRange { start: 500, end: 999 }));
        assert_eq!(parse_range_header("bytes=-100", 1000), Some(ByteRange { start: 900, end: 999 }));
        assert_eq!(parse_range_header("bytes=0-5000", 1000), Some(ByteRange { start: 0, end: 999 }));
        assert!(parse_range_header("bytes=1000-1005", 1000).is_none());
    }
}
