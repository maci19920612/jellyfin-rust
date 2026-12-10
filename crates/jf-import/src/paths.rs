//! Upstream paths, GUIDs and dates in jellyfin-rust's form.

use std::path::Path;
use std::str::FromStr;

/// A `--map-path FROM=TO` rewrite of upstream path prefixes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathMap {
    pub from: String,
    pub to: String,
}

impl FromStr for PathMap {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (from, to) = s
            .split_once('=')
            .ok_or_else(|| format!("expected FROM=TO, got {s:?}"))?;
        if from.is_empty() || to.is_empty() {
            return Err(format!("expected FROM=TO with both sides set, got {s:?}"));
        }
        Ok(Self {
            from: from.to_string(),
            to: to.to_string(),
        })
    }
}

/// Turns upstream paths into the paths jellyfin-rust sees.
#[derive(Debug, Clone)]
pub struct PathMapper {
    app_data: String,
    metadata: String,
    maps: Vec<PathMap>,
}

impl PathMapper {
    pub fn new(app_data: &Path, metadata: &Path, maps: Vec<PathMap>) -> Self {
        Self {
            app_data: app_data.to_string_lossy().to_string(),
            metadata: metadata.to_string_lossy().to_string(),
            maps,
        }
    }

    /// Expands `%AppDataPath%` and `%MetadataPath%`, applies the longest `--map-path` prefix
    /// that matches whole path components, and writes Windows paths with `/`.
    pub fn map(&self, upstream: &str) -> String {
        let expanded = if let Some(rest) = upstream.strip_prefix("%AppDataPath%") {
            format!("{}{rest}", self.app_data)
        } else if let Some(rest) = upstream.strip_prefix("%MetadataPath%") {
            format!("{}{rest}", self.metadata)
        } else {
            upstream.to_string()
        };
        let path = slashes(&expanded);
        let best = self
            .maps
            .iter()
            .filter_map(|m| {
                let from = trim_end_slash(&slashes(&m.from));
                let rest = path.strip_prefix(&from)?;
                (rest.is_empty() || rest.starts_with('/')).then(|| (from.len(), m, rest.to_string()))
            })
            .max_by_key(|(len, _, _)| *len);
        match best {
            Some((_, m, rest)) => format!("{}{rest}", trim_end_slash(&m.to)),
            None => path,
        }
    }
}

/// Windows paths (`D:\x`, `D:/x`, `\\server\share`) with `/` separators; others unchanged.
fn slashes(p: &str) -> String {
    let b = p.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    if drive || p.starts_with("\\\\") {
        p.replace('\\', "/")
    } else {
        p.to_string()
    }
}

fn trim_end_slash(p: &str) -> String {
    let t = p.trim_end_matches('/');
    if t.is_empty() { p.to_string() } else { t.to_string() }
}

/// An upstream GUID (any case, with or without hyphens or braces) as 32 lowercase hex digits.
pub fn normalize_guid(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// An upstream UTC date (`yyyy-MM-dd HH:mm:ss` with optional fraction) as RFC 3339.
pub fn convert_date(raw: &str) -> Option<String> {
    let t = raw.trim().trim_end_matches('Z').replace('T', " ");
    let naive = chrono::NaiveDateTime::parse_from_str(&t, "%Y-%m-%d %H:%M:%S%.f").ok()?;
    Some(naive.and_utc().to_rfc3339())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapper(maps: &[(&str, &str)]) -> PathMapper {
        PathMapper::new(
            Path::new("/old/data"),
            Path::new("/old/metadata"),
            maps.iter()
                .map(|(f, t)| PathMap {
                    from: f.to_string(),
                    to: t.to_string(),
                })
                .collect(),
        )
    }

    #[test]
    fn maps_longest_prefix_on_component_boundary() {
        let m = mapper(&[("/media", "/srv"), ("/media/movies", "/films"), ("/music/", "/tunes/")]);
        assert_eq!(m.map("/media/movies/A/A.mkv"), "/films/A/A.mkv");
        assert_eq!(m.map("/media/shows/B.mkv"), "/srv/shows/B.mkv");
        assert_eq!(m.map("/media"), "/srv");
        assert_eq!(m.map("/music/a.flac"), "/tunes/a.flac");
    }

    #[test]
    fn does_not_map_partial_component() {
        let m = mapper(&[("/media", "/srv")]);
        assert_eq!(m.map("/media2/x.mkv"), "/media2/x.mkv");
        assert_eq!(m.map("/other/x.mkv"), "/other/x.mkv");
    }

    #[test]
    fn expands_virtual_paths() {
        let m = mapper(&[("/old/metadata", "/copied/metadata")]);
        assert_eq!(
            m.map("%AppDataPath%/root/default/Movies"),
            "/old/data/root/default/Movies"
        );
        assert_eq!(
            m.map("%MetadataPath%/library/ab/poster.jpg"),
            "/copied/metadata/library/ab/poster.jpg"
        );
    }

    #[test]
    fn maps_windows_paths() {
        let m = mapper(&[(r"D:\Media", "/srv/media")]);
        assert_eq!(m.map(r"D:\Media\Movies\A.mkv"), "/srv/media/Movies/A.mkv");
        assert_eq!(m.map(r"E:\Other\B.mkv"), "E:/Other/B.mkv");
        let m = mapper(&[("//nas/share", "/mnt/share")]);
        assert_eq!(m.map(r"\\nas\share\C.mkv"), "/mnt/share/C.mkv");
    }

    #[test]
    fn path_map_parses_first_equals() {
        let p: PathMap = "/a=b=/c".parse().unwrap();
        assert_eq!(p.from, "/a");
        assert_eq!(p.to, "b=/c");
        assert!("/a".parse::<PathMap>().is_err());
        assert!("=/b".parse::<PathMap>().is_err());
        assert!("/a=".parse::<PathMap>().is_err());
    }

    #[test]
    fn normalize_guid_handles_formats() {
        let want = "a1b2c3d400000000000000000000000a";
        assert_eq!(normalize_guid("A1B2C3D4-0000-0000-0000-00000000000A"), want);
        assert_eq!(normalize_guid("{a1b2c3d4-0000-0000-0000-00000000000a}"), want);
        assert_eq!(normalize_guid("A1B2C3D400000000000000000000000A"), want);
    }

    #[test]
    fn convert_date_handles_fraction_and_plain() {
        assert_eq!(
            convert_date("2020-01-02 03:04:05").as_deref(),
            Some("2020-01-02T03:04:05+00:00")
        );
        assert_eq!(
            convert_date("2020-01-02 03:04:05.1234567").as_deref(),
            Some("2020-01-02T03:04:05.123456700+00:00")
        );
        assert_eq!(
            convert_date("2020-01-02T03:04:05Z").as_deref(),
            Some("2020-01-02T03:04:05+00:00")
        );
        assert_eq!(convert_date("not a date"), None);
        assert_eq!(convert_date(""), None);
    }
}
