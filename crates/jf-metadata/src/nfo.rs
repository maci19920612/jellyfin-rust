use std::path::Path;

use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NfoMetadata {
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub sort_title: Option<String>,
    pub overview: Option<String>,
    pub year: Option<i32>,
    pub premiere_date: Option<String>,
    pub community_rating: Option<f64>,
    pub official_rating: Option<String>,
    pub genres: Vec<String>,
    pub studios: Vec<String>,
    pub people: Vec<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

pub fn parse_nfo_file(path: &Path) -> Option<NfoMetadata> {
    let content = std::fs::read_to_string(path).ok()?;
    parse_nfo_str(&content)
}

pub fn parse_nfo_str(xml: &str) -> Option<NfoMetadata> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut meta = NfoMetadata::default();
    let mut current_tag: Option<String> = None;
    let mut in_actor = false;
    let mut depth = 0usize;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                depth += 1;
                let name = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if depth == 2 {
                    if name == "actor" {
                        in_actor = true;
                        current_tag = None;
                    } else {
                        current_tag = Some(name);
                    }
                } else if depth == 3 && in_actor && name == "name" {
                    current_tag = Some("actor_name".to_string());
                }
            }
            Ok(Event::End(_)) => {
                if depth == 2 {
                    current_tag = None;
                    in_actor = false;
                } else if depth == 3 && in_actor {
                    current_tag = None;
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Text(e)) => {
                if let Some(ref tag) = current_tag
                    && let Ok(text) = e.unescape()
                {
                    let text = text.trim().to_string();
                    if text.is_empty() {
                        continue;
                    }
                    match tag.as_str() {
                        "title" => meta.title = Some(text),
                        "originaltitle" => meta.original_title = Some(text),
                        "sorttitle" => meta.sort_title = Some(text),
                        "plot" => meta.overview = Some(text),
                        "outline" if meta.overview.is_none() => meta.overview = Some(text),
                        "year" => meta.year = text.parse().ok(),
                        "premiered" | "aired" | "releasedate" => {
                            if meta.premiere_date.is_none() {
                                meta.premiere_date = Some(text);
                            }
                        }
                        "rating" => meta.community_rating = text.parse().ok(),
                        "mpaa" => meta.official_rating = Some(text),
                        "genre" => meta.genres.push(text),
                        "studio" => meta.studios.push(text),
                        "director" | "credits" | "actor_name" => meta.people.push(text),
                        "season" => meta.season = text.parse().ok(),
                        "episode" => meta.episode = text.parse().ok(),
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }

    Some(meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from Jellyfin.XbmcMetadata.Tests
    #[test]
    fn parses_movie_and_actor_nfo() {
        let xml = r#"
        <movie>
            <title>The Matrix</title>
            <year>1999</year>
            <rating>8.7</rating>
            <mpaa>R</mpaa>
            <plot>A computer hacker learns the truth.</plot>
            <genre>Action</genre>
            <genre>Sci-Fi</genre>
            <studio>Warner Bros.</studio>
            <director>Lana Wachowski</director>
            <actor><name>Keanu Reeves</name></actor>
        </movie>
        "#;
        let m = parse_nfo_str(xml).unwrap();
        assert_eq!(m.title.as_deref(), Some("The Matrix"));
        assert_eq!(m.year, Some(1999));
        assert_eq!(m.community_rating, Some(8.7));
        assert_eq!(m.genres, vec!["Action", "Sci-Fi"]);
        assert_eq!(m.people, vec!["Lana Wachowski", "Keanu Reeves"]);
    }
}
