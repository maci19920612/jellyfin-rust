//! The parts of TheTVDB v4 API records the plugin uses. TheTVDB sends `null` for empty lists and
//! omits fields freely, so every field is optional or defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

/// `null` or missing → the type's default.
fn nullable<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// An id TheTVDB sends as a number or a string.
fn id_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Option::<serde_json::Value>::deserialize(d)? {
        Some(serde_json::Value::String(s)) => s,
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    })
}

/// One entry of `/search` (snake_case, unlike the records).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchResult {
    #[serde(deserialize_with = "id_string")]
    pub tvdb_id: String,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    #[serde(rename = "type", deserialize_with = "nullable")]
    pub kind: String,
    pub year: Option<String>,
    pub slug: Option<String>,
    pub image_url: Option<String>,
    pub thumbnail: Option<String>,
    pub overview: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub overviews: BTreeMap<String, String>,
    #[serde(deserialize_with = "nullable")]
    pub translations: BTreeMap<String, String>,
    pub primary_language: Option<String>,
    pub first_air_time: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub remote_ids: Vec<RemoteId>,
    pub country: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteId {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    #[serde(rename = "type")]
    pub kind: Option<i64>,
    #[serde(deserialize_with = "nullable")]
    pub source_name: String,
}

/// One entry of `/search/remoteid/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteIdResult {
    pub series: Option<SeriesBase>,
    pub movie: Option<MovieBase>,
    pub people: Option<PeopleBase>,
    pub episode: Option<EpisodeBase>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Status {
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeriesBase {
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    pub slug: Option<String>,
    pub image: Option<String>,
    pub year: Option<String>,
    pub first_aired: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MovieBase {
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    pub slug: Option<String>,
    pub year: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PeopleBase {
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    pub image: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Genre {
    #[serde(deserialize_with = "nullable")]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CompanyType {
    pub company_type_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Company {
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    pub country: Option<String>,
    pub company_type: Option<CompanyType>,
    pub primary_company_type: Option<i64>,
}

/// A movie's companies, by role.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Companies {
    #[serde(deserialize_with = "nullable")]
    pub studio: Vec<Company>,
    #[serde(deserialize_with = "nullable")]
    pub network: Vec<Company>,
    #[serde(deserialize_with = "nullable")]
    pub production: Vec<Company>,
    #[serde(deserialize_with = "nullable")]
    pub distributor: Vec<Company>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContentRating {
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    #[serde(deserialize_with = "nullable")]
    pub country: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Tag {
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    pub tag_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Alias {
    #[serde(deserialize_with = "nullable")]
    pub language: String,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
}

/// Air days as TheTVDB sends them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AirDays {
    pub sunday: bool,
    pub monday: bool,
    pub tuesday: bool,
    pub wednesday: bool,
    pub thursday: bool,
    pub friday: bool,
    pub saturday: bool,
}

/// A cast or crew entry. `kind`: 1 director, 2 writer, 3 actor, 4 guest star, 5 crew,
/// 6 creator, 7 producer, 8 showrunner, 9 musical guest, 10 host, 11 executive producer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Character {
    pub id: i64,
    pub name: Option<String>,
    pub people_id: Option<i64>,
    pub person_name: Option<String>,
    #[serde(rename = "personImgURL", alias = "personImgUrl")]
    pub person_img_url: Option<String>,
    pub image: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<i64>,
    pub people_type: Option<String>,
    pub sort: Option<i64>,
    pub is_featured: bool,
}

/// An image. `kind` is an artwork type id (see `/artwork/types`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Artwork {
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub image: String,
    pub thumbnail: Option<String>,
    pub language: Option<String>,
    #[serde(rename = "type")]
    pub kind: i64,
    pub score: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub season_id: Option<i64>,
    pub episode_id: Option<i64>,
    pub includes_text: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ArtworkType {
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    pub record_type: Option<String>,
    pub slug: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Translation {
    pub name: Option<String>,
    pub overview: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub language: String,
    pub tagline: Option<String>,
    pub is_primary: Option<bool>,
    pub is_alias: Option<bool>,
    #[serde(deserialize_with = "nullable")]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Translations {
    #[serde(deserialize_with = "nullable")]
    pub name_translations: Vec<Translation>,
    #[serde(deserialize_with = "nullable")]
    pub overview_translations: Vec<Translation>,
    #[serde(deserialize_with = "nullable")]
    pub alias: Vec<String>,
}

impl Translations {
    pub fn name(&self, language: &str) -> Option<&str> {
        self.name_translations
            .iter()
            .find(|t| t.language == language)
            .and_then(|t| t.name.as_deref())
            .filter(|n| !n.trim().is_empty())
    }

    pub fn overview(&self, language: &str) -> Option<&str> {
        self.overview_translations
            .iter()
            .find(|t| t.language == language)
            .and_then(|t| t.overview.as_deref())
            .filter(|n| !n.trim().is_empty())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeasonType {
    pub id: Option<i64>,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeasonBase {
    pub id: i64,
    pub number: Option<i64>,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<SeasonType>,
    pub image: Option<String>,
    pub series_id: Option<i64>,
    pub year: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EpisodeBase {
    pub id: i64,
    pub series_id: Option<i64>,
    pub name: Option<String>,
    pub aired: Option<String>,
    pub runtime: Option<i64>,
    pub overview: Option<String>,
    pub image: Option<String>,
    pub number: Option<i64>,
    pub season_number: Option<i64>,
    pub absolute_number: Option<i64>,
    pub airs_before_season: Option<i64>,
    pub airs_before_episode: Option<i64>,
    pub airs_after_season: Option<i64>,
    pub finale_type: Option<String>,
    pub year: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub name_translations: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub overview_translations: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeriesExtended {
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    pub slug: Option<String>,
    pub image: Option<String>,
    pub first_aired: Option<String>,
    pub last_aired: Option<String>,
    pub year: Option<String>,
    pub original_country: Option<String>,
    pub original_language: Option<String>,
    pub status: Option<Status>,
    pub overview: Option<String>,
    pub average_runtime: Option<i64>,
    pub airs_days: Option<AirDays>,
    pub airs_time: Option<String>,
    pub score: Option<f64>,
    #[serde(deserialize_with = "nullable")]
    pub genres: Vec<Genre>,
    #[serde(deserialize_with = "nullable")]
    pub companies: Vec<Company>,
    pub original_network: Option<Company>,
    pub latest_network: Option<Company>,
    #[serde(deserialize_with = "nullable")]
    pub content_ratings: Vec<ContentRating>,
    #[serde(deserialize_with = "nullable")]
    pub remote_ids: Vec<RemoteId>,
    #[serde(deserialize_with = "nullable")]
    pub characters: Vec<Character>,
    #[serde(deserialize_with = "nullable")]
    pub artworks: Vec<Artwork>,
    pub translations: Option<Translations>,
    #[serde(deserialize_with = "nullable")]
    pub tags: Vec<Tag>,
    #[serde(deserialize_with = "nullable")]
    pub seasons: Vec<SeasonBase>,
    #[serde(deserialize_with = "nullable")]
    pub episodes: Vec<EpisodeBase>,
    #[serde(deserialize_with = "nullable")]
    pub aliases: Vec<Alias>,
    #[serde(deserialize_with = "nullable")]
    pub lists: Vec<ListRef>,
    #[serde(deserialize_with = "nullable")]
    pub name_translations: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub overview_translations: Vec<String>,
}

/// A list (collection) a record belongs to.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListRef {
    pub id: i64,
    pub name: Option<String>,
    pub is_official: bool,
}

/// `/series/{id}/episodes/{season-type}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeriesEpisodes {
    pub series: Option<SeriesBase>,
    #[serde(deserialize_with = "nullable")]
    pub episodes: Vec<EpisodeBase>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeasonExtended {
    pub id: i64,
    pub number: Option<i64>,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<SeasonType>,
    pub image: Option<String>,
    pub series_id: Option<i64>,
    pub year: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub artwork: Vec<Artwork>,
    #[serde(deserialize_with = "nullable")]
    pub episodes: Vec<EpisodeBase>,
    pub translations: Option<Translations>,
    #[serde(deserialize_with = "nullable")]
    pub name_translations: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub overview_translations: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EpisodeExtended {
    pub id: i64,
    pub series_id: Option<i64>,
    pub name: Option<String>,
    pub aired: Option<String>,
    pub runtime: Option<i64>,
    pub overview: Option<String>,
    pub image: Option<String>,
    pub number: Option<i64>,
    pub season_number: Option<i64>,
    pub absolute_number: Option<i64>,
    pub airs_before_season: Option<i64>,
    pub airs_before_episode: Option<i64>,
    pub airs_after_season: Option<i64>,
    pub year: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub characters: Vec<Character>,
    #[serde(deserialize_with = "nullable")]
    pub content_ratings: Vec<ContentRating>,
    #[serde(deserialize_with = "nullable")]
    pub remote_ids: Vec<RemoteId>,
    pub translations: Option<Translations>,
    #[serde(deserialize_with = "nullable")]
    pub name_translations: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub overview_translations: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Release {
    pub country: Option<String>,
    pub date: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MovieExtended {
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    pub slug: Option<String>,
    pub image: Option<String>,
    pub year: Option<String>,
    pub runtime: Option<i64>,
    pub score: Option<f64>,
    pub status: Option<Status>,
    pub original_country: Option<String>,
    pub original_language: Option<String>,
    #[serde(rename = "first_release", alias = "firstRelease")]
    pub first_release: Option<Release>,
    #[serde(deserialize_with = "nullable")]
    pub releases: Vec<Release>,
    #[serde(deserialize_with = "nullable")]
    pub genres: Vec<Genre>,
    pub companies: Option<Companies>,
    #[serde(deserialize_with = "nullable")]
    pub content_ratings: Vec<ContentRating>,
    #[serde(deserialize_with = "nullable")]
    pub remote_ids: Vec<RemoteId>,
    #[serde(deserialize_with = "nullable")]
    pub characters: Vec<Character>,
    #[serde(deserialize_with = "nullable")]
    pub artworks: Vec<Artwork>,
    pub translations: Option<Translations>,
    #[serde(deserialize_with = "nullable")]
    pub tags: Vec<Tag>,
    #[serde(deserialize_with = "nullable")]
    pub aliases: Vec<Alias>,
    #[serde(deserialize_with = "nullable")]
    pub production_countries: Vec<ProductionCountry>,
    #[serde(deserialize_with = "nullable")]
    pub lists: Vec<ListRef>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProductionCountry {
    pub country: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Biography {
    pub biography: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub language: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PeopleExtended {
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    pub slug: Option<String>,
    pub image: Option<String>,
    pub birth: Option<String>,
    pub death: Option<String>,
    pub birth_place: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub remote_ids: Vec<RemoteId>,
    #[serde(deserialize_with = "nullable")]
    pub biographies: Vec<Biography>,
    pub translations: Option<Translations>,
    #[serde(deserialize_with = "nullable")]
    pub aliases: Vec<Alias>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Language {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub name: Option<String>,
    pub native_name: Option<String>,
    pub short_code: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Country {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub name: Option<String>,
    pub short_code: Option<String>,
}

/// One entry of `/updates`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EntityUpdate {
    #[serde(deserialize_with = "nullable")]
    pub entity_type: String,
    #[serde(deserialize_with = "nullable")]
    pub method: String,
    pub record_id: i64,
    pub series_id: Option<i64>,
    pub time_stamp: Option<i64>,
    pub merge_to_id: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nulls_and_numeric_ids_are_accepted() {
        let s: SeriesExtended = serde_json::from_value(json!({
            "id": 1, "name": "X", "genres": null, "characters": null, "translations": null
        }))
        .unwrap();
        assert!(s.genres.is_empty());
        let r: SearchResult = serde_json::from_value(json!({ "tvdb_id": 5, "name": null })).unwrap();
        assert_eq!(r.tvdb_id, "5");
        assert_eq!(r.name, "");
    }
}
