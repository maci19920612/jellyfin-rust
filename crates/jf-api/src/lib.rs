pub mod build_info;
pub mod client_ip;
pub mod direct_play;
pub mod dto;
pub mod error;
pub mod missing;
pub mod providers;
pub mod refresh;
pub mod external_urls;
pub mod extractors;
pub mod media_delete;
pub mod net;
pub mod openapi;
pub mod routes;
pub mod screen_grab;
pub mod segments;
pub mod state;
pub mod stream_progress;
pub mod syncplay;
pub mod tasks;
pub mod trickplay;
pub mod ws;

use std::borrow::Cow;

use axum::extract::{DefaultBodyLimit, Request};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;
use http::header::{HeaderName, HeaderValue};
use tower_http::trace::TraceLayer;

pub use state::AppState;

pub async fn security_headers(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("SAMEORIGIN"),
    );
    h.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    if !h.contains_key(http::header::CONTENT_SECURITY_POLICY) {
        h.insert(
            http::header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'self'; script-src 'self' 'wasm-unsafe-eval' https://www.gstatic.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self'; frame-ancestors 'self'",
            ),
        );
    }
    resp
}

/// The request path as logged: everything after `/Auth/Keys/` (any case, anywhere in the
/// path) is replaced, because `DELETE /Auth/Keys/{key}` can carry a full API key.
fn redact_path(path: &str) -> Cow<'_, str> {
    const MARKER: &[u8] = b"/auth/keys/";
    let found = path
        .as_bytes()
        .windows(MARKER.len())
        .position(|w| w.eq_ignore_ascii_case(MARKER));
    match found {
        // MARKER is ASCII, so `end` falls on a char boundary.
        Some(start) if path.len() > start + MARKER.len() => {
            let end = start + MARKER.len();
            Cow::Owned(format!("{}{{redacted}}", &path[..end]))
        }
        _ => Cow::Borrowed(path),
    }
}

pub fn build_router(state: AppState) -> Router {
    // Log only method + path (redacting query strings such as ?api_key=... and keys in paths)
    let trace = TraceLayer::new_for_http().make_span_with(|req: &http::Request<_>| {
        tracing::info_span!(
            "http_request",
            method = %req.method(),
            path = %redact_path(req.uri().path()),
        )
    });

    routes::router()
        .layer(DefaultBodyLimit::max(512 * 1024))
        .layer(middleware::from_fn(security_headers))
        .layer(trace)
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::redact_path;

    #[test]
    fn redact_path_hides_key() {
        let key = "1e9ac7f0d2b34c5a8e6f7a0b1c2d3e4f5a6b7c8d9e0f1a2b";
        for (path, logged) in [
            (format!("/Auth/Keys/{key}"), "/Auth/Keys/{redacted}"),
            (format!("/auth/keys/{key}"), "/auth/keys/{redacted}"),
            (format!("/emby/Auth/Keys/{key}/x"), "/emby/Auth/Keys/{redacted}"),
            ("/Auth/Keys".to_string(), "/Auth/Keys"),
            ("/Auth/Keys/".to_string(), "/Auth/Keys/"),
            ("/Items/abc".to_string(), "/Items/abc"),
        ] {
            assert_eq!(redact_path(&path), logged);
        }
    }
}
