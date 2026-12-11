//! Client address extraction for rate limiting and local-network decisions.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRef, FromRequestParts};
use http::request::Parts;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp {
    /// Peer address. For a trusted proxy peer (loopback or `trusted_proxies`) the client
    /// address the proxy sent: from `X-Forwarded-For`, else `X-Real-IP`, else
    /// `Forwarded: for=`; the peer if none of them holds a usable address.
    pub ip: IpAddr,
    /// True only for a loopback peer with none of those headers.
    pub is_local: bool,
}

/// An IP address or CIDR range (IPv4 or IPv6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpCidr {
    addr: IpAddr,
    prefix: u8,
}

impl IpCidr {
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        let (addr_s, prefix_s) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = addr_s
            .parse()
            .map_err(|_| format!("invalid trusted proxy address: {s:?}"))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix_s {
            None => max,
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("invalid trusted proxy prefix length: {s:?}"))?,
        };
        Ok(Self { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX.checked_shl(32 - self.prefix as u32).unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX.checked_shl(128 - self.prefix as u32).unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// Reverse proxies whose `X-Forwarded-For` header is trusted. Loopback is
/// always trusted.
#[derive(Debug, Clone, Default)]
pub struct TrustedProxies(Arc<Vec<IpCidr>>);

impl TrustedProxies {
    /// Parses a comma-separated list of IPs/CIDRs; empty input gives an empty list.
    pub fn parse(list: &str) -> Result<Self, String> {
        let cidrs = list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(IpCidr::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self(Arc::new(cidrs)))
    }

    pub fn is_trusted(&self, ip: IpAddr) -> bool {
        ip.is_loopback() || self.0.iter().any(|c| c.contains(ip))
    }
}

/// Parses an address as proxies write it: bare, `ip:port`, `[v6]` or `[v6]:port`, optionally
/// quoted. `unknown`, obfuscated identifiers (`_hidden`) and garbage give `None`.
fn parse_forwarded_addr(s: &str) -> Option<IpAddr> {
    let s = s.trim().trim_matches('"').trim();
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(ip);
    }
    if let Ok(sa) = s.parse::<SocketAddr>() {
        return Some(sa.ip());
    }
    let v6 = s.strip_prefix('[')?.strip_suffix(']')?;
    v6.parse::<Ipv6Addr>().ok().map(IpAddr::V6)
}

/// The usable `for=` addresses of all `Forwarded` headers (RFC 7239), in order.
fn forwarded_for_hops<'a>(values: impl Iterator<Item = &'a str>) -> Vec<IpAddr> {
    values
        .flat_map(|v| v.split(','))
        .filter_map(|element| {
            element.split(';').find_map(|pair| {
                let (name, value) = pair.split_once('=')?;
                name.trim()
                    .eq_ignore_ascii_case("for")
                    .then(|| parse_forwarded_addr(value))
                    .flatten()
            })
        })
        .collect()
}

/// Rightmost hop that is not itself a trusted proxy; otherwise the leftmost one.
fn client_hop(hops: &[IpAddr], trusted: &TrustedProxies) -> Option<IpAddr> {
    hops.iter()
        .rev()
        .find(|ip| !trusted.is_trusted(**ip))
        .or_else(|| hops.first())
        .copied()
}

impl<S> FromRequestParts<S> for ClientIp
where
    S: Send + Sync,
    TrustedProxies: FromRef<S>,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let trusted = TrustedProxies::from_ref(state);
        let Some(peer) = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip())
        else {
            return Ok(Self {
                ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                is_local: false,
            });
        };
        if !trusted.is_trusted(peer) {
            return Ok(Self {
                ip: peer,
                is_local: false,
            });
        }
        let h = &parts.headers;
        let has_proxy_header = h.contains_key("x-forwarded-for")
            || h.contains_key("forwarded")
            || h.contains_key("x-real-ip");
        let values = |name: &'static str| {
            h.get_all(name).iter().filter_map(|v| v.to_str().ok())
        };
        let xff: Vec<IpAddr> = values("x-forwarded-for")
            .flat_map(|v| v.split(','))
            .filter_map(parse_forwarded_addr)
            .collect();
        let ip = client_hop(&xff, &trusted)
            .or_else(|| values("x-real-ip").last().and_then(parse_forwarded_addr))
            .or_else(|| client_hop(&forwarded_for_hops(values("forwarded")), &trusted))
            .unwrap_or(peer);
        Ok(Self {
            ip,
            is_local: peer.is_loopback() && !has_proxy_header,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Request;

    async fn extract(peer: Option<&str>, xff: Option<&str>) -> ClientIp {
        extract_with(peer, xff, "").await
    }

    async fn extract_with(peer: Option<&str>, xff: Option<&str>, trusted: &str) -> ClientIp {
        let headers: Vec<(&str, &str)> = xff.map(|x| ("x-forwarded-for", x)).into_iter().collect();
        extract_headers(peer, &headers, trusted).await
    }

    async fn extract_headers(
        peer: Option<&str>,
        headers: &[(&str, &str)],
        trusted: &str,
    ) -> ClientIp {
        let mut b = Request::builder();
        for (name, value) in headers {
            b = b.header(*name, *value);
        }
        let mut req = b.body(()).unwrap();
        if let Some(p) = peer {
            req.extensions_mut()
                .insert(ConnectInfo(SocketAddr::new(p.parse().unwrap(), 40000)));
        }
        let (mut parts, _) = req.into_parts();
        let state = TrustedProxies::parse(trusted).unwrap();
        ClientIp::from_request_parts(&mut parts, &state).await.unwrap()
    }

    #[tokio::test]
    async fn loopback_peer_is_local() {
        let c = extract(Some("127.0.0.1"), None).await;
        assert_eq!(c.ip, "127.0.0.1".parse::<IpAddr>().unwrap());
        assert!(c.is_local);
    }

    #[tokio::test]
    async fn forwarded_loopback_is_not_local() {
        let c = extract(Some("127.0.0.1"), Some("203.0.113.9, 198.51.100.7")).await;
        assert_eq!(c.ip, "198.51.100.7".parse::<IpAddr>().unwrap());
        assert!(!c.is_local);
    }

    #[tokio::test]
    async fn remote_peer_ignores_xff() {
        let c = extract(Some("192.0.2.5"), Some("203.0.113.9")).await;
        assert_eq!(c.ip, "192.0.2.5".parse::<IpAddr>().unwrap());
        assert!(!c.is_local);
    }

    #[tokio::test]
    async fn missing_connect_info_is_remote() {
        let c = extract(None, None).await;
        assert_eq!(c.ip, IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        assert!(!c.is_local);
    }

    fn addr(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[tokio::test]
    async fn trusted_proxy_peer_uses_xff() {
        let c = extract_with(Some("10.0.0.2"), Some("203.0.113.9"), "10.0.0.0/8").await;
        assert_eq!(c.ip, addr("203.0.113.9"));
        assert!(!c.is_local);
    }

    #[tokio::test]
    async fn untrusted_private_peer_ignores_xff() {
        let c = extract_with(Some("10.0.0.2"), Some("203.0.113.9"), "").await;
        assert_eq!(c.ip, addr("10.0.0.2"));
        assert!(!c.is_local);
    }

    #[tokio::test]
    async fn xff_skips_trusted_hops() {
        let c = extract_with(
            Some("127.0.0.1"),
            Some("203.0.113.9, 10.0.0.3"),
            "10.0.0.0/8",
        )
        .await;
        assert_eq!(c.ip, addr("203.0.113.9"));
    }

    #[tokio::test]
    async fn all_trusted_xff_falls_back_to_leftmost() {
        let c = extract_with(Some("127.0.0.1"), Some("10.0.0.4, 10.0.0.3"), "10.0.0.0/8").await;
        assert_eq!(c.ip, addr("10.0.0.4"));
    }

    #[tokio::test]
    async fn xff_entries_with_ports() {
        for (xff, want) in [
            ("203.0.113.9:4711", "203.0.113.9"),
            ("[2001:db8::9]:4711", "2001:db8::9"),
            ("[2001:db8::9]", "2001:db8::9"),
            ("2001:db8::9", "2001:db8::9"),
            ("unknown, 203.0.113.9:80", "203.0.113.9"),
        ] {
            let c = extract(Some("127.0.0.1"), Some(xff)).await;
            assert_eq!(c.ip, addr(want), "{xff}");
            assert!(!c.is_local);
        }
    }

    #[tokio::test]
    async fn x_real_ip_when_xff_is_missing_or_unusable() {
        for xff in [None, Some("unknown"), Some("not-an-ip, _hidden")] {
            let mut headers = vec![("x-real-ip", "203.0.113.9")];
            headers.extend(xff.map(|x| ("x-forwarded-for", x)));
            let c = extract_headers(Some("127.0.0.1"), &headers, "").await;
            assert_eq!(c.ip, addr("203.0.113.9"), "{xff:?}");
            assert!(!c.is_local);
        }
        let headers = [("x-real-ip", "[2001:db8::9]:4711")];
        let c = extract_headers(Some("10.0.0.2"), &headers, "10.0.0.0/8").await;
        assert_eq!(c.ip, addr("2001:db8::9"));
        // A usable X-Forwarded-For wins.
        let headers = [("x-real-ip", "203.0.113.9"), ("x-forwarded-for", "198.51.100.7")];
        let c = extract_headers(Some("127.0.0.1"), &headers, "").await;
        assert_eq!(c.ip, addr("198.51.100.7"));
    }

    #[tokio::test]
    async fn forwarded_for_forms() {
        for (fwd, want) in [
            ("for=203.0.113.9;proto=https", "203.0.113.9"),
            ("For=203.0.113.9:8080", "203.0.113.9"),
            ("proto=https;for=\"203.0.113.9:8080\"", "203.0.113.9"),
            ("for=\"[2001:db8::9]:4711\";by=10.0.0.2", "2001:db8::9"),
            ("for=\"[2001:db8::9]\"", "2001:db8::9"),
            ("for=unknown, for=198.51.100.7", "198.51.100.7"),
            ("for=_hidden;proto=http, for=198.51.100.7;by=_proxy", "198.51.100.7"),
        ] {
            let c = extract_headers(Some("127.0.0.1"), &[("forwarded", fwd)], "").await;
            assert_eq!(c.ip, addr(want), "{fwd}");
            assert!(!c.is_local);
        }
        // Same hop rule as X-Forwarded-For: rightmost entry that is not a trusted proxy.
        let fwd = [("forwarded", "for=203.0.113.9, for=198.51.100.7, for=10.0.0.3")];
        let c = extract_headers(Some("127.0.0.1"), &fwd, "10.0.0.0/8").await;
        assert_eq!(c.ip, addr("198.51.100.7"));
        // X-Real-IP comes before Forwarded.
        let headers = [("forwarded", "for=198.51.100.7"), ("x-real-ip", "203.0.113.9")];
        let c = extract_headers(Some("127.0.0.1"), &headers, "").await;
        assert_eq!(c.ip, addr("203.0.113.9"));
    }

    #[tokio::test]
    async fn unusable_proxy_headers_keep_the_peer_but_not_local() {
        let headers = [
            ("x-forwarded-for", "unknown"),
            ("x-real-ip", "garbage"),
            ("forwarded", "for=_hidden"),
        ];
        let c = extract_headers(Some("127.0.0.1"), &headers, "").await;
        assert_eq!(c.ip, addr("127.0.0.1"));
        assert!(!c.is_local);
    }

    #[tokio::test]
    async fn untrusted_peer_ignores_all_proxy_headers() {
        let headers = [("x-real-ip", "203.0.113.9"), ("forwarded", "for=198.51.100.7")];
        let c = extract_headers(Some("192.0.2.5"), &headers, "").await;
        assert_eq!(c.ip, addr("192.0.2.5"));
        assert!(!c.is_local);
    }

    #[test]
    fn parses_ip_and_cidr_lists() {
        let t = TrustedProxies::parse("10.0.0.0/8, 192.0.2.7 ,2001:db8::/32,").unwrap();
        assert!(t.is_trusted(addr("10.200.1.1")));
        assert!(t.is_trusted(addr("192.0.2.7")));
        assert!(!t.is_trusted(addr("192.0.2.8")));
        assert!(t.is_trusted(addr("2001:db8::1")));
        assert!(!t.is_trusted(addr("2001:db9::1")));
        assert!(t.is_trusted(addr("127.0.0.1")));
        assert!(!TrustedProxies::parse("").unwrap().is_trusted(addr("10.0.0.1")));
        assert!(TrustedProxies::parse("0.0.0.0/0").unwrap().is_trusted(addr("203.0.113.1")));
    }

    #[test]
    fn rejects_bad_entries() {
        assert!(TrustedProxies::parse("10.0.0.0/8, nonsense").is_err());
        assert!(TrustedProxies::parse("10.0.0.0/33").is_err());
        assert!(TrustedProxies::parse("2001:db8::/129").is_err());
        assert!(TrustedProxies::parse("10.0.0.0/x").is_err());
    }
}

/// The IPv4 address an IPv6 address stands for, if it embeds one: IPv4-mapped (`::ffff:a.b.c.d`),
/// IPv4-compatible (`::a.b.c.d`), NAT64 (`64:ff9b::/96`, `64:ff9b:1::/48`) and 6to4 (`2002::/16`).
/// Address guards judge such forms by the IPv4 address inside, since a gateway may deliver them
/// to it.
pub(crate) fn embedded_ipv4(v6: std::net::Ipv6Addr) -> Option<std::net::Ipv4Addr> {
    use std::net::Ipv4Addr;
    if let Some(v4) = v6.to_ipv4_mapped() {
        return Some(v4);
    }
    let s = v6.segments();
    let octets =
        |hi: u16, lo: u16| Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
    let nat64 = s[0] == 0x64 && s[1] == 0xff9b && s[2..6].iter().all(|&x| x == 0);
    let nat64_local = s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1;
    let compat = s[..6].iter().all(|&x| x == 0);
    if nat64 || nat64_local || compat {
        return Some(octets(s[6], s[7]));
    }
    // 6to4 embeds the address in bits 16-47.
    (s[0] == 0x2002).then(|| octets(s[1], s[2]))
}
