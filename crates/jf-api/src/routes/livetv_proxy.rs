//! Proxies a Live TV channel's upstream stream so non-admin users never see
//! (or fetch directly) the provider URL, which can embed credentials.
//!
//! Because the server fetches on behalf of any user, the upstream URL comes
//! from M3U contents and is treated as untrusted: only http/https, and never
//! link-local (cloud metadata), unspecified or multicast/broadcast addresses.
//! Loopback and private LAN addresses stay allowed for local tuner software.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::response::Response;
use http::{header, HeaderValue, StatusCode};
use reqwest::redirect::Policy;
use reqwest::Url;

use crate::error::ApiError;
use crate::extractors::MediaAuth;
use crate::state::AppState;

const MAX_REDIRECTS: usize = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

fn v4_refused(ip: Ipv4Addr) -> bool {
    ip.is_link_local() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast()
}

fn v6_refused(ip: Ipv6Addr) -> bool {
    if let Some(v4) = crate::client_ip::embedded_ipv4(ip) {
        return v4_refused(v4);
    }
    ip.is_unspecified() || ip.is_multicast() || (ip.segments()[0] & 0xffc0) == 0xfe80
}

fn ip_refused(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_refused(v4),
        IpAddr::V6(v6) => v6_refused(v6),
    }
}

/// The host as an IP address when it is a literal (the URL parser has already
/// normalised odd IPv4 spellings such as `0x7f.1`); `None` for a domain name.
fn literal_ip(url: &Url) -> Option<IpAddr> {
    url.host_str()?
        .trim_matches(|c| c == '[' || c == ']')
        .parse()
        .ok()
}

fn redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let target = attempt.url();
        if !matches!(target.scheme(), "http" | "https") {
            return attempt.error("redirect to a non-http(s) URL");
        }
        if literal_ip(target).is_some_and(ip_refused) {
            return attempt.error("redirect to a refused address");
        }
        attempt.follow()
    })
}

/// Validates `raw` and returns the parsed URL plus the address to pin for the
/// connection when the host is a name.
async fn validate_upstream(raw: &str) -> Result<(Url, Option<(String, Vec<SocketAddr>)>), ApiError> {
    let url = Url::parse(raw.trim())
        .map_err(|_| ApiError::BadRequest("Channel stream URL is not a valid URL".into()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ApiError::BadRequest(
            "Only http and https stream URLs can be proxied".into(),
        ));
    }
    if let Some(ip) = literal_ip(&url) {
        return if ip_refused(ip) {
            Err(ApiError::Forbidden)
        } else {
            Ok((url, None))
        };
    }
    let host = url
        .host_str()
        .ok_or_else(|| ApiError::BadRequest("Channel stream URL has no host".into()))?
        .to_string();
    let port = url
        .port_or_known_default()
        .ok_or_else(|| ApiError::BadRequest("Channel stream URL has no port".into()))?;
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| ApiError::BadGateway(format!("Could not resolve stream host: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(ApiError::BadGateway("Stream host did not resolve".into()));
    }
    if addrs.iter().any(|a| ip_refused(a.ip())) {
        return Err(ApiError::Forbidden);
    }
    Ok((url, Some((host, addrs))))
}

#[utoipa::path(
    get,
    path = "/LiveTv/Channels/{channel_id}/stream",
    tag = "LiveTv",
    summary = "Stream a Live TV channel",
    params(
        ("channel_id" = String, Path, description = "Channel id"),
    ),
    responses(
        (status = 200, description = "Success", content_type = "video/*"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not found"),
    ),
    security(("token" = []), ("stream_token" = [])),
)]
pub async fn stream_channel(
    auth: MediaAuth,
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
) -> Result<Response, ApiError> {
    auth.authorize_channel(&state, &channel_id).await?;
    let ch = state
        .db
        .get_live_tv_channel(&channel_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Channel {channel_id} not found")))?;
    let (url, pin) = validate_upstream(&ch.stream_url).await?;

    // No overall timeout: live streams run indefinitely.
    let mut builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(redirect_policy())
        .no_proxy();
    if let Some((host, addrs)) = pin {
        // Every address was validated; pin them all so the connector can still
        // fall back (e.g. `localhost` resolving to ::1 first) without re-resolving.
        builder = builder.resolve_to_addrs(&host, &addrs);
    }
    let client = builder
        .build()
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("building proxy client: {e}")))?;

    let upstream = client
        .get(url)
        .send()
        .await
        .map_err(|e| {
            // The URL can carry provider credentials (in its query); never log it.
            let e = e.without_url();
            tracing::warn!(channel = %channel_id, error = %e, "live tv upstream request failed");
            ApiError::BadGateway("Could not reach the stream".into())
        })?;
    if !upstream.status().is_success() {
        tracing::warn!(channel = %channel_id, status = %upstream.status(), "live tv upstream returned an error");
        return Err(ApiError::BadGateway("The stream returned an error".into()));
    }

    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/octet-stream"));
    let mut resp = Response::new(Body::from_stream(upstream.bytes_stream()));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(header::CONTENT_TYPE, content_type);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::ip_refused;

    #[test]
    fn metadata_address_is_refused_in_every_ipv6_spelling() {
        for addr in [
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
            "64:ff9b:1::a9fe:a9fe",
            "2002:a9fe:a9fe::1",
            "::169.254.169.254",
            "::",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(ip_refused(addr.parse().unwrap()), "{addr}");
        }
        // Loopback and LAN tuners, and public addresses in the embedded forms, stay allowed.
        for addr in ["127.0.0.1", "::1", "192.168.1.5", "64:ff9b::5db8:d822", "2002:5db8:d822::1"] {
            assert!(!ip_refused(addr.parse().unwrap()), "{addr}");
        }
    }
}
