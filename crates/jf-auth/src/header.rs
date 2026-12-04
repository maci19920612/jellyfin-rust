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
}
