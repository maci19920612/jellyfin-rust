#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientAuthInfo {
    pub client: String,
    pub device: String,
    pub device_id: String,
    pub version: String,
    pub token: Option<String>,
}

/// Port of `Jellyfin.Api.Auth.CustomAuthenticationHandler` MediaBrowser/Emby header parser.
pub fn parse_auth_header(header_value: &str) -> Option<ClientAuthInfo> {
    let trimmed = header_value.trim();
    let rest = trimmed
        .strip_prefix("MediaBrowser")
        .or_else(|| trimmed.strip_prefix("Emby"))
        .map(str::trim)?;

    let mut info = ClientAuthInfo::default();
    let mut chars = rest.chars().peekable();

    while chars.peek().is_some() {
        while let Some(&c) = chars.peek() {
            if c == ',' || c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
        if chars.peek().is_none() {
            break;
        }

        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c == ',' {
                break;
            }
            key.push(c);
            chars.next();
        }
        let key = key.trim().to_ascii_lowercase();
        if chars.peek() == Some(&'=') {
            chars.next();
        } else {
            continue;
        }

        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }

        let mut value = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(esc) = chars.next() {
                        value.push(esc);
                    }
                } else if c == '"' {
                    break;
                } else {
                    value.push(c);
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                value.push(c);
                chars.next();
            }
            value = value.trim().to_string();
        }

        let value = url_decode(&value);
        match key.as_str() {
            "client" => info.client = value,
            "device" => info.device = value,
            "deviceid" => info.device_id = value,
            "version" => info.version = value,
            "token" if !value.is_empty() => info.token = Some(value),
            _ => {}
        }
    }

    Some(info)
}

/// `System.Net.WebUtility.UrlDecode`, which upstream's `AuthorizationContext`
/// runs on every value: `+` becomes a space, `%XX` becomes that byte, and the
/// bytes are read as UTF-8 (invalid sequences become U+FFFD). A `%` not
/// followed by two hex digits is kept as it is.
fn url_decode(value: &str) -> String {
    if !value.contains(['%', '+']) {
        return value.to_string();
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => match (
                bytes.get(i + 1).and_then(hex),
                bytes.get(i + 2).and_then(hex),
            ) {
                (Some(hi), Some(lo)) => {
                    out.push(hi << 4 | lo);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: &u8) -> Option<u8> {
    (*b as char).to_digit(16).map(|d| d as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mediabrowser_and_emby_headers() {
        let raw = r#"MediaBrowser Client="Jellyfin Web", Device="Chrome", DeviceId="dev-1", Version="10.10.0", Token="abc""#;
        let p = parse_auth_header(raw).unwrap();
        assert_eq!(p.client, "Jellyfin Web");
        assert_eq!(p.device, "Chrome");
        assert_eq!(p.device_id, "dev-1");
        assert_eq!(p.version, "10.10.0");
        assert_eq!(p.token.as_deref(), Some("abc"));

        let emby = r#"Emby Client="Swiftfin", Device="Apple TV", DeviceId="tv1", Version="1.2""#;
        assert_eq!(parse_auth_header(emby).unwrap().token, None);
        assert!(parse_auth_header("Bearer xyz").is_none());
    }

    fn device(raw_value: &str) -> String {
        parse_auth_header(&format!(
            r#"MediaBrowser Client="c", Device="{raw_value}", DeviceId="d", Version="1""#
        ))
        .unwrap()
        .device
    }

    #[test]
    fn url_decodes_percent_escapes_like_upstream() {
        assert_eq!(
            device("Bob's %22Work%22 Mac %5C 1%2B2 100%25"),
            r#"Bob's "Work" Mac \ 1+2 100%"#
        );
        assert_eq!(device("D%C3%A1vid's PC"), "Dávid's PC");
    }

    #[test]
    fn plus_decodes_to_space() {
        assert_eq!(device("a+b"), "a b");
    }

    #[test]
    fn comma_inside_quotes_is_kept() {
        assert_eq!(device("Living Room, 4K"), "Living Room, 4K");
    }

    #[test]
    fn invalid_or_truncated_percent_sequences_are_kept() {
        assert_eq!(device("50% off %zz %4"), "50% off %zz %4");
        assert_eq!(device("%"), "%");
    }

    #[test]
    fn unquoted_values_are_decoded_too() {
        let p = parse_auth_header("MediaBrowser Device=My%20TV, Token=abc").unwrap();
        assert_eq!(p.device, "My TV");
        assert_eq!(p.token.as_deref(), Some("abc"));
    }

    #[test]
    fn ascii_token_and_device_id_are_unchanged() {
        let raw = r#"MediaBrowser Client="Jellyfin Web", DeviceId="TW96aWxsYS81LjA_dev-1", Token="0123456789abcdef""#;
        let p = parse_auth_header(raw).unwrap();
        assert_eq!(p.device_id, "TW96aWxsYS81LjA_dev-1");
        assert_eq!(p.token.as_deref(), Some("0123456789abcdef"));
    }
}
