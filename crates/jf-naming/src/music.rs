use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTrack {
    pub disc_number: Option<i32>,
    pub track_number: Option<i32>,
    pub title: String,
}

/// Port of `Emby.Naming.Audio.MultiDiscAlbum` directory parser (`CD1`, `Disc 2`, `Disk 03`).
pub fn parse_disc_dir(dir_name: &str) -> Option<i32> {
    static DISC_RE: OnceLock<Regex> = OnceLock::new();
    let re = DISC_RE.get_or_init(|| Regex::new(r"(?i)^(?:cd|disc|disk)[\s\._-]*(\d{1,2})$").unwrap());
    re.captures(dir_name.trim())
        .and_then(|c| c[1].parse::<i32>().ok())
}

pub fn parse_track_name(stem: &str) -> ParsedTrack {
    static DISC_TRACK_RE: OnceLock<Regex> = OnceLock::new();
    static TRACK_RE: OnceLock<Regex> = OnceLock::new();

    let disc_re = DISC_TRACK_RE.get_or_init(|| {
        Regex::new(r"^(?P<disc>\d{1,2})-(?P<track>\d{1,3})[\s\._-]+(?P<title>.+)$").unwrap()
    });
    if let Some(caps) = disc_re.captures(stem.trim()) {
        return ParsedTrack {
            disc_number: caps["disc"].parse().ok(),
            track_number: caps["track"].parse().ok(),
            title: caps["title"].trim().to_string(),
        };
    }

    let track_re = TRACK_RE.get_or_init(|| {
        Regex::new(r"^(?P<track>\d{1,3})(?:\s*-\s*|\.\s*|\s+)(?P<title>.+)$").unwrap()
    });
    if let Some(caps) = track_re.captures(stem.trim()) {
        return ParsedTrack {
            disc_number: None,
            track_number: caps["track"].parse().ok(),
            title: caps["title"].trim().to_string(),
        };
    }

    ParsedTrack {
        disc_number: None,
        track_number: None,
        title: stem.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_disc_and_tracks() {
        assert_eq!(parse_disc_dir("CD1"), Some(1));
        assert_eq!(parse_disc_dir("Disc 02"), Some(2));
        assert_eq!(parse_disc_dir("Disk 3"), Some(3));
        assert_eq!(
            parse_track_name("2-04. Money"),
            ParsedTrack {
                disc_number: Some(2),
                track_number: Some(4),
                title: "Money".into(),
            }
        );
    }
}
