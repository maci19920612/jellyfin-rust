//! Fetching remote resources safely: only public `http`/`https` addresses, pinned DNS, no
//! redirects (SSRF guard).

use jf_metadata::TvMazeProvider;

use crate::error::ApiError;

pub fn is_forbidden_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.octets()[0] == 0 // 0.0.0.0/8 ("this network")
                || v4.is_broadcast()
                || v4.is_multicast()
                // Benchmarking 198.18.0.0/15
                || (v4.octets()[0] == 198 && (v4.octets()[1] & 0xfe) == 18)
                // Reserved 240.0.0.0/4 (includes 255.255.255.255)
                || v4.octets()[0] >= 240
                // CGNAT 100.64.0.0/10
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() {
                return true;
            }
            if let Some(v4) = crate::client_ip::embedded_ipv4(v6) {
                return is_forbidden_ip(std::net::IpAddr::V4(v4));
            }
            v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
        }
    }
}

/// Validates that a remote image URL is HTTP(S) and resolves only to public IPs (SSRF guard),
/// returning `(host, pinned_addr)` so the caller pins the exact validated IP and disables redirects.
pub async fn validate_public_http_url(raw_url: &str) -> Result<(String, std::net::SocketAddr), ApiError> {
    let uri: http::Uri = raw_url
        .parse()
        .map_err(|_| ApiError::BadRequest("Invalid URL".to_string()))?;
    let scheme = uri.scheme_str().unwrap_or("");
    if !matches!(scheme, "http" | "https") {
        return Err(ApiError::BadRequest("Only http/https URLs are allowed".to_string()));
    }
    let host = uri
        .host()
        .ok_or_else(|| ApiError::BadRequest("URL host is required".to_string()))?
        .to_string();
    let port = uri
        .port_u16()
        .unwrap_or(if scheme == "https" { 443 } else { 80 });
    let addrs = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|_| ApiError::BadRequest("Unable to resolve URL host".to_string()))?;
    let mut first_public: Option<std::net::SocketAddr> = None;
    for addr in addrs {
        if is_forbidden_ip(addr.ip()) {
            return Err(ApiError::Forbidden);
        }
        if first_public.is_none() {
            first_public = Some(addr);
        }
    }
    let pinned = first_public
        .ok_or_else(|| ApiError::BadRequest("URL host did not resolve".to_string()))?;
    Ok((host, pinned))
}

/// Downloads an image from a public `http`/`https` URL (the pinned, redirect-free download).
pub async fn fetch_public_image(url: &str) -> Result<Vec<u8>, ApiError> {
    let (host, pinned) = validate_public_http_url(url).await?;
    TvMazeProvider::download_image_pinned(url, &host, pinned)
        .await
        .ok_or_else(|| ApiError::BadGateway("the image could not be downloaded".into()))
}

/// Downloads images for the server (refresh, person photos, the image picker). The server uses
/// [`PublicImageFetcher`]; tests can install their own.
pub trait ImageFetcher: Send + Sync {
    fn fetch<'a>(&'a self, url: &'a str) -> futures::future::BoxFuture<'a, Result<Vec<u8>, ApiError>>;
}

/// Downloads with [`fetch_public_image`]: public addresses only, no redirects.
pub struct PublicImageFetcher;

impl ImageFetcher for PublicImageFetcher {
    fn fetch<'a>(&'a self, url: &'a str) -> futures::future::BoxFuture<'a, Result<Vec<u8>, ApiError>> {
        Box::pin(fetch_public_image(url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_and_local_addresses_are_forbidden() {
        for ip in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "169.254.1.1", "100.64.0.1", "::1", "fd00::1", "fe80::1", "::ffff:127.0.0.1"] {
            assert!(is_forbidden_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(!is_forbidden_ip("93.184.216.34".parse().unwrap()));
    }

    fn forbidden(s: &str) -> bool {
        is_forbidden_ip(s.parse().expect("valid test address"))
    }

    #[test]
    fn forbidden_ip_ranges() {
        // IPv4 reserved ranges
        assert!(forbidden("0.1.2.3")); // 0.0.0.0/8
        assert!(forbidden("198.18.0.1")); // 198.18.0.0/15
        assert!(forbidden("198.19.255.254"));
        assert!(forbidden("240.0.0.1")); // 240.0.0.0/4
        assert!(forbidden("255.255.255.255"));
        // IPv6 forms embedding a forbidden IPv4
        assert!(forbidden("64:ff9b::7f00:1")); // NAT64 64:ff9b::/96
        assert!(forbidden("64:ff9b:1::7f00:1")); // NAT64 local-use 64:ff9b:1::/48
        assert!(forbidden("2002:c0a8:0101::1")); // 6to4 2002::/16
        assert!(forbidden("::127.0.0.1")); // IPv4-compatible ::/96
        // Public controls, including IPv6 forms embedding a public IPv4
        assert!(!forbidden("93.184.216.34"));
        assert!(!forbidden("2606:4700::1"));
        assert!(!forbidden("64:ff9b::5db8:d822"));
        assert!(!forbidden("2002:5db8:d822::1"));
    }

    #[tokio::test]
    async fn fetching_from_a_private_address_is_refused_without_connecting() {
        assert!(matches!(fetch_public_image("http://127.0.0.1:9/x.jpg").await, Err(ApiError::Forbidden)));
        assert!(matches!(fetch_public_image("file:///etc/passwd").await, Err(ApiError::BadRequest(_))));
    }
}
