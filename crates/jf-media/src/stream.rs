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

/// Opens a file a media worker wrote (an HLS playlist or segment, a thumbnail, a resized image)
/// for reading. Anything there but a regular file, such as a symlink, a FIFO or a directory,
/// counts as not found: a compromised worker must not make the server read or serve another
/// file through its output.
pub fn open_worker_output_sync(path: &Path) -> std::io::Result<std::fs::File> {
    let not_regular = || std::io::Error::new(std::io::ErrorKind::NotFound, "not a regular file");
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW refuses a symlink (ELOOP). O_NONBLOCK keeps the open of a FIFO from waiting
        // for a writer; it does not change how a regular file reads.
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|e| {
                if e.raw_os_error() == Some(libc::ELOOP) {
                    not_regular()
                } else {
                    e
                }
            })?
    };
    #[cfg(not(unix))]
    let file = {
        if !std::fs::symlink_metadata(path)?.is_file() {
            return Err(not_regular());
        }
        std::fs::File::open(path)?
    };
    if !file.metadata()?.is_file() {
        return Err(not_regular());
    }
    Ok(file)
}

/// [`open_worker_output_sync`] on the blocking pool.
pub async fn open_worker_output(path: &Path) -> std::io::Result<File> {
    let path = path.to_path_buf();
    let file = tokio::task::spawn_blocking(move || open_worker_output_sync(&path))
        .await
        .map_err(std::io::Error::other)??;
    Ok(File::from_std(file))
}

fn open_error(e: std::io::Error) -> StreamError {
    if e.kind() == std::io::ErrorKind::NotFound {
        StreamError::NotFound
    } else {
        StreamError::Io(e)
    }
}

pub async fn stream_file(path: &Path, request_headers: &HeaderMap) -> Result<Response, StreamError> {
    let file = File::open(path).await.map_err(open_error)?;
    stream_open_file(file, path, request_headers).await
}

/// [`stream_file`] for a file a media worker wrote: see [`open_worker_output_sync`].
pub async fn stream_worker_output(
    path: &Path,
    request_headers: &HeaderMap,
) -> Result<Response, StreamError> {
    let file = open_worker_output(path).await.map_err(open_error)?;
    stream_open_file(file, path, request_headers).await
}

/// A strong ETag of a file as it is now: another size or time of change is another file. A client
/// that goes on with an interrupted download needs one (a `URLSession` of Apple's keeps nothing
/// of a download without it).
fn file_etag(metadata: &std::fs::Metadata) -> Option<String> {
    let changed = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(format!("\"{:x}-{:x}\"", metadata.len(), changed.as_nanos()))
}

fn with_etag(etag: Option<String>) -> http::response::Builder {
    match etag {
        Some(etag) => Response::builder().header(header::ETAG, etag),
        None => Response::builder(),
    }
}

/// Whether the range a request asks for may be served: not if its `If-Range` names another version
/// of the file than `etag`, or a date (which is never sent), and then it gets the whole file.
fn if_range_matches(request_headers: &HeaderMap, etag: Option<&str>) -> bool {
    match request_headers.get(header::IF_RANGE) {
        None => true,
        Some(wanted) => etag.is_some_and(|etag| wanted.as_bytes() == etag.as_bytes()),
    }
}

async fn stream_open_file(
    mut file: File,
    path: &Path,
    request_headers: &HeaderMap,
) -> Result<Response, StreamError> {
    let metadata = file.metadata().await?;
    let file_size = metadata.len();
    let etag = file_etag(&metadata);
    let content_type = content_type_for_path(path);

    if let Some(range_val) = request_headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .filter(|_| if_range_matches(request_headers, etag.as_deref()))
    {
        match parse_range_header(range_val, file_size) {
            Some(range) => {
                let length = range.end - range.start + 1;
                file.seek(SeekFrom::Start(range.start)).await?;
                let limited = file.take(length);
                let body = Body::from_stream(ReaderStream::new(limited));
                return Ok(with_etag(etag)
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
    Ok(with_etag(etag)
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

    #[tokio::test]
    async fn a_download_goes_on_only_with_the_same_file() {
        let path = std::env::temp_dir().join(format!("jf-etag-{}.mkv", uuid::Uuid::new_v4().simple()));
        std::fs::write(&path, b"0123456789").unwrap();
        async fn get(path: &Path, headers: &[(header::HeaderName, &str)]) -> (StatusCode, String, Vec<u8>) {
            let headers: HeaderMap = headers.iter().map(|(k, v)| (k.clone(), v.parse().unwrap())).collect();
            let response = stream_file(path, &headers).await.unwrap();
            let etag = response.headers()[header::ETAG].to_str().unwrap().to_string();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            (status, etag, body.to_vec())
        }

        let (status, etag, _) = get(&path, &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(etag.starts_with('"') && etag.ends_with('"'), "{etag}");
        let rest = [(header::RANGE, "bytes=4-"), (header::IF_RANGE, etag.as_str())];
        assert_eq!(get(&path, &rest).await, (StatusCode::PARTIAL_CONTENT, etag.clone(), b"456789".to_vec()));
        // Without a condition a range is a range, as before.
        assert_eq!(get(&path, &rest[..1]).await.0, StatusCode::PARTIAL_CONTENT);

        // Another file in its place: from the start.
        std::fs::write(&path, b"abcdefghijkl").unwrap();
        let (status, changed, body) = get(&path, &rest).await;
        assert_eq!((status, body), (StatusCode::OK, b"abcdefghijkl".to_vec()));
        assert_ne!(changed, etag);
        let dated = [(header::RANGE, "bytes=4-"), (header::IF_RANGE, "Wed, 21 Oct 2015 07:28:00 GMT")];
        assert_eq!(get(&path, &dated).await.0, StatusCode::OK);
        std::fs::remove_file(&path).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn worker_output_must_be_a_regular_file() {
        use std::io::{ErrorKind, Read};

        let dir = std::env::temp_dir().join(format!(
            "jf-worker-output-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seg_00000.ts"), b"segment").unwrap();
        std::fs::write(dir.join("secret"), b"secret").unwrap();
        std::os::unix::fs::symlink(dir.join("secret"), dir.join("seg_00001.ts")).unwrap();
        let fifo = std::ffi::CString::new(
            dir.join("seg_00002.ts")
                .into_os_string()
                .into_encoded_bytes(),
        )
        .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        std::fs::create_dir(dir.join("seg_00003.ts")).unwrap();

        let mut segment = String::new();
        open_worker_output_sync(&dir.join("seg_00000.ts"))
            .unwrap()
            .read_to_string(&mut segment)
            .unwrap();
        assert_eq!(segment, "segment");
        let headers = HeaderMap::new();
        let served = stream_worker_output(&dir.join("seg_00000.ts"), &headers).await;
        assert_eq!(served.unwrap().status(), StatusCode::OK);

        // A symlink, a FIFO (opened without blocking), a directory, nothing.
        for name in [
            "seg_00001.ts",
            "seg_00002.ts",
            "seg_00003.ts",
            "seg_00004.ts",
        ] {
            let path = dir.join(name);
            let opened = open_worker_output_sync(&path).map(drop);
            assert_eq!(opened.unwrap_err().kind(), ErrorKind::NotFound, "{name}");
            let opened =
                tokio::time::timeout(std::time::Duration::from_secs(5), open_worker_output(&path))
                    .await
                    .expect("opening does not block");
            assert_eq!(
                opened.map(drop).unwrap_err().kind(),
                ErrorKind::NotFound,
                "{name}"
            );
            let served = stream_worker_output(&path, &headers).await;
            assert!(matches!(served, Err(StreamError::NotFound)), "{name}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
