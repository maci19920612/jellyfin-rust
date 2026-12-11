pub mod client_ip;
pub mod dto;
pub mod error;
pub mod missing;
pub mod providers;
pub mod refresh;
pub mod external_urls;
pub mod extractors;
pub mod media_delete;
pub mod net;
pub mod routes;
pub mod state;
pub mod syncplay;
pub mod tasks;
pub mod ws;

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
                "default-src 'self'; script-src 'self' 'wasm-unsafe-eval' https://www.gstatic.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self' ws: wss:; frame-ancestors 'self'",
            ),
        );
    }
    resp
}

pub fn build_router(state: AppState) -> Router {
    // Log only method + path (redacting query strings such as ?api_key=...)
    let trace = TraceLayer::new_for_http().make_span_with(|req: &http::Request<_>| {
        tracing::info_span!(
            "http_request",
            method = %req.method(),
            path = %req.uri().path(),
        )
    });

    routes::router()
        .layer(DefaultBodyLimit::max(512 * 1024))
        .layer(middleware::from_fn(security_headers))
        .layer(trace)
        .with_state(state)
}
