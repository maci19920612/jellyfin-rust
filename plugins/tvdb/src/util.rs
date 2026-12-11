//! Small helpers shared by the providers (ports of upstream's TvdbUtils and extensions).

use jf_plugin_sdk::ProviderIds;

use crate::model::RemoteId;

/// `name` lowercased with "the", "&" and punctuation evened out, for loose title comparison.
pub fn comparable_name(name: &str) -> String {
    let mut n = format!(" {} ", name.to_lowercase());
    n = n.replace(", the", "").replace(" the ", " ").replace('&', " and ");
    let mut out = String::with_capacity(n.len());
    let mut space = false;
    for c in n.chars() {
        if c.is_alphanumeric() {
            out.push(c);
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    out.trim().to_owned()
}

/// `"Title (2001)"` → `("Title", Some(2001))`.
pub fn split_year(name: &str) -> (String, Option<i32>) {
    let t = name.trim();
    if t.ends_with(')')
        && let Some(open) = t.rfind('(')
        && let Ok(year) = t[open + 1..t.len() - 1].trim().parse::<i32>()
        && (1800..=2200).contains(&year)
    {
        return (t[..open].trim().to_owned(), Some(year));
    }
    (t.to_owned(), None)
}

/// The year of a `YYYY-MM-DD` date (or a bare year).
pub fn year_of(date: Option<&str>) -> Option<i32> {
    date?.get(..4)?.parse().ok()
}

/// `YYYY-MM-DD` dates only (TheTVDB sometimes sends empty strings).
pub fn date(d: Option<&str>) -> Option<String> {
    d.map(str::trim).filter(|d| d.len() >= 10 && year_of(Some(d)).is_some()).map(|d| d[..10].to_owned())
}

/// Upstream accepts only absolute http(s) image URLs whose path names a file (TheTVDB sometimes
/// sends a bare folder URL, jellyfin-plugin-tvdb#260).
pub fn valid_image_url(url: Option<&str>) -> Option<String> {
    let url = url.map(str::trim).filter(|u| !u.is_empty())?;
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let (host, path) = path.split_once('/').unwrap_or((path, ""));
    (!host.is_empty() && !path.is_empty() && !path.ends_with('/')).then(|| url.to_owned())
}

/// The IMDb, TheMovieDb and Zap2It ids among TheTVDB's remote ids. TheTVDB sometimes sends a
/// TheMovieDb id as `{id}-{title}`; only the id is kept.
pub fn add_remote_ids(ids: &mut ProviderIds, remote: &[RemoteId]) {
    let find = |source: &str| remote.iter().find(|r| r.source_name.eq_ignore_ascii_case(source)).map(|r| r.id.trim().to_owned());
    if let Some(v) = find("IMDB").filter(|v| !v.is_empty()) {
        ids.insert("Imdb".into(), v);
    }
    if let Some(v) = find("Zap2It").filter(|v| !v.is_empty()) {
        ids.insert("Zap2It".into(), v);
    }
    if let Some(v) = find("TheMovieDB.com").map(|v| v.split('-').next().unwrap_or("").to_owned()).filter(|v| !v.is_empty()) {
        ids.insert("Tmdb".into(), v);
    }
}

/// The Tvdb id in `ids`, if it is a number.
pub fn tvdb_id(ids: &ProviderIds) -> Option<i64> {
    ids.get("Tvdb").and_then(|v| v.trim().parse().ok()).filter(|v| *v > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_years_and_ids() {
        assert_eq!(comparable_name("The Show & Co., Ltd!"), "show and co ltd");
        assert_eq!(split_year("Synthetic Show (2001)"), ("Synthetic Show".into(), Some(2001)));
        assert_eq!(split_year("Show (Part 2)"), ("Show (Part 2)".into(), None));
        assert_eq!(date(Some("2001-09-14 00:00:00")).as_deref(), Some("2001-09-14"));
        assert_eq!(date(Some("")), None);
        let mut ids = ProviderIds::new();
        add_remote_ids(&mut ids, &[RemoteId { id: "5001-some-title".into(), kind: None, source_name: "TheMovieDB.com".into() }]);
        assert_eq!(ids.get("Tmdb").map(String::as_str), Some("5001"));
        assert!(valid_image_url(Some("https://a.example/x/y.jpg")).is_some());
        for bad in ["", "https://a.example/banners/", "https://a.example", "ftp://a.example/x.jpg", "/x.jpg"] {
            assert!(valid_image_url(Some(bad)).is_none(), "{bad}");
        }
    }
}
