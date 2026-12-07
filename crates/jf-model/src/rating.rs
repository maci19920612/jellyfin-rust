/// Known rating tokens and their age values.
const TOKENS: &[(&str, i32)] = &[
    ("G", 0),
    ("TV-Y", 0),
    ("TV-G", 0),
    ("E", 0),
    ("TV-Y7", 7),
    ("TV-Y7-FV", 7),
    ("PG", 10),
    ("TV-PG", 10),
    ("PG-13", 13),
    ("T", 13),
    ("TV-14", 14),
    ("R", 17),
    ("TV-MA", 17),
    ("M", 17),
    ("NC-17", 18),
    ("AO", 18),
    ("X", 18),
    ("XXX", 18),
];

/// Prefixes stripped before matching, in any order ("Rated R", "US:PG", "US:Rated R").
const PREFIXES: &[&str] = &["RATED ", "RATED:", "US-", "US:"];

/// Map a content rating string (MPAA, TV or numeric style) to a numeric age value.
/// Returns `None` for unrated or unrecognised ratings.
pub fn parental_rating_value(rating: &str) -> Option<i32> {
    let upper = rating.trim().to_ascii_uppercase();
    let mut key = upper.as_str();
    while let Some(rest) = PREFIXES.iter().find_map(|p| key.strip_prefix(p)) {
        key = rest.trim_start();
    }
    if key.is_empty() {
        return None;
    }
    // The longest known token the string starts with, ending at a non-alphanumeric
    // character, so "TV-MA-L" is TV-MA, "NC-17" is not 17 and "R18+" is not R.
    let token = TOKENS
        .iter()
        .filter(|(t, _)| {
            key.strip_prefix(t)
                .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric()))
        })
        .max_by_key(|(t, _)| t.len());
    if let Some((_, value)) = token {
        return Some(*value);
    }
    // Fall back to the first integer in 0..=21 (e.g. "FSK 16", "12A").
    key.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<i32>().ok())
        .find(|n| (0..=21).contains(n))
}

#[cfg(test)]
mod tests {
    use super::parental_rating_value;

    #[test]
    fn rating_values() {
        let table: &[(&str, Option<i32>)] = &[
            ("G", Some(0)),
            ("TV-Y", Some(0)),
            ("TV-G", Some(0)),
            ("E", Some(0)),
            ("TV-Y7", Some(7)),
            ("TV-Y7-FV", Some(7)),
            ("PG", Some(10)),
            ("TV-PG", Some(10)),
            ("PG-13", Some(13)),
            ("T", Some(13)),
            ("TV-14", Some(14)),
            ("R", Some(17)),
            ("TV-MA", Some(17)),
            ("M", Some(17)),
            ("NC-17", Some(18)),
            ("AO", Some(18)),
            ("X", Some(18)),
            ("XXX", Some(18)),
            ("pg-13", Some(13)),
            ("US-PG", Some(10)),
            ("us:R", Some(17)),
            ("FSK 16", Some(16)),
            ("12A", Some(12)),
            ("Not Rated", None),
            ("", None),
            // Kodi's TMDB scraper writes `<mpaa>Rated R</mpaa>`.
            ("Rated R", Some(17)),
            ("Rated TV-MA", Some(17)),
            ("Rated X", Some(18)),
            ("Rated M", Some(17)),
            ("Rated NC-17", Some(18)),
            ("rated: pg-13", Some(13)),
            ("Rated PG-13 for violence", Some(13)),
            ("US:Rated R", Some(17)),
            ("Rated", None),
            ("Unrated", None),
            ("NR", None),
            // Descriptor suffixes keep the leading rating.
            ("TV-MA-L", Some(17)),
            ("TV-14-LV", Some(14)),
            // A token glued to digits is not that token.
            ("R18+", Some(18)),
            ("E10+", Some(10)),
            ("MA 15+", Some(15)),
        ];
        for (input, want) in table {
            assert_eq!(parental_rating_value(input), *want, "input {input:?}");
        }
    }
}
