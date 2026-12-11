//! How a scan updates an item that is already in the database.

use jf_db::{ItemLocks, ItemRow};

/// Which scanned values are guesses from the file or folder name rather than from an NFO or
/// the media file itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct Guessed {
    /// The name came from the file or folder name.
    pub name: bool,
    /// The production year came from the file or folder name.
    pub production_year: bool,
    /// The sort name came from an NFO sort title (otherwise it was derived from the name).
    pub sort_title_from_nfo: bool,
}

/// Merges a freshly scanned row into the stored one.
pub fn merge_scanned(
    existing: Option<&ItemRow>,
    scanned: ItemRow,
    guessed: Guessed,
    locks: &ItemLocks,
) -> ItemRow {
    let Some(old) = existing else {
        return scanned;
    };
    let mut m = scanned;

    let name_taken = !m.name.trim().is_empty() && !guessed.name;
    if !name_taken {
        m.name = old.name.clone();
    }
    m.sort_name = if name_taken && guessed.sort_title_from_nfo {
        m.sort_name
    } else if m.name != old.name {
        jf_model::make_sort_name(&m.name)
    } else {
        old.sort_name.clone()
    };
    m.original_title = keep_text(&old.original_title, m.original_title);
    m.overview = keep_text(&old.overview, m.overview);
    m.production_year = if guessed.production_year && old.production_year.is_some() {
        old.production_year
    } else {
        m.production_year.or(old.production_year)
    };
    m.premiere_date = keep_text(&old.premiere_date, m.premiere_date);
    m.genres_json = keep_list(&old.genres_json, m.genres_json);
    m.studios_json = keep_list(&old.studios_json, m.studios_json);
    m.people_json = keep_list(&old.people_json, m.people_json);
    m.community_rating = m.community_rating.or(old.community_rating);
    m.official_rating = keep_text(&old.official_rating, m.official_rating);

    m.container = keep_text(&old.container, m.container);
    m.chapters_json = keep_list(&old.chapters_json, m.chapters_json);
    m.media_streams_json = keep_list(&old.media_streams_json, m.media_streams_json);
    m.size_bytes = m.size_bytes.or(old.size_bytes);
    m.runtime_ticks = m.runtime_ticks.or(old.runtime_ticks);

    m.date_created = old.date_created.clone();
    locks.restore_locked(&mut m, old);
    m
}

/// The scanned text unless it is missing or blank.
fn keep_text(old: &Option<String>, new: Option<String>) -> Option<String> {
    match new {
        Some(v) if !v.trim().is_empty() => Some(v),
        _ => old.clone(),
    }
}

/// The scanned JSON list unless it is empty.
fn keep_list(old: &str, new: String) -> String {
    let t = new.trim();
    if t.is_empty() || t == "[]" {
        old.to_string()
    } else {
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> ItemRow {
        ItemRow {
            id: "id1".into(),
            parent_id: None,
            library_id: "lib".into(),
            item_type: "Movie".into(),
            name: "Stored".into(),
            sort_name: "stored".into(),
            original_title: Some("Stored Original".into()),
            overview: Some("Stored overview".into()),
            path: Some("/media/a.mkv".into()),
            container: Some("mkv".into()),
            production_year: Some(2001),
            premiere_date: Some("2001-01-01".into()),
            index_number: None,
            parent_index_number: None,
            series_id: None,
            series_name: None,
            season_id: None,
            album_id: None,
            album_name: None,
            artist_names_json: "[]".into(),
            genres_json: r#"["Drama"]"#.into(),
            studios_json: r#"["Studio"]"#.into(),
            people_json: r#"[{"Name":"Actor"}]"#.into(),
            chapters_json: "[]".into(),
            community_rating: Some(7.0),
            official_rating: Some("PG".into()),
            runtime_ticks: Some(100),
            media_streams_json: r#"[{"Index":0}]"#.into(),
            size_bytes: Some(10),
            date_created: "2020-01-01T00:00:00+00:00".into(),
            date_modified: "2020-01-01T00:00:00+00:00".into(),
            ..ItemRow::default()
        }
    }

    /// What a scan of a file without NFO produces: only guesses and technical data.
    fn bare_scan() -> ItemRow {
        let mut r = row();
        r.name = "a".into();
        r.sort_name = "a".into();
        r.original_title = None;
        r.overview = None;
        r.production_year = None;
        r.premiere_date = None;
        r.genres_json = "[]".into();
        r.studios_json = "[]".into();
        r.people_json = "[]".into();
        r.community_rating = None;
        r.official_rating = None;
        r.media_streams_json = r#"[{"Index":0},{"Index":1}]"#.into();
        r.size_bytes = Some(20);
        r.runtime_ticks = Some(200);
        r.date_created = "2030-01-01T00:00:00+00:00".into();
        r.date_modified = "2030-01-01T00:00:00+00:00".into();
        r
    }

    fn guessed_name() -> Guessed {
        Guessed {
            name: true,
            ..Default::default()
        }
    }

    #[test]
    fn new_item_takes_scanned() {
        let scanned = bare_scan();
        let merged = merge_scanned(None, scanned.clone(), guessed_name(), &ItemLocks::default());
        assert_eq!(merged.name, scanned.name);
        assert_eq!(merged.date_created, scanned.date_created);
    }

    #[test]
    fn missing_scanned_value_keeps_existing() {
        let stored = row();
        let merged = merge_scanned(Some(&stored), bare_scan(), guessed_name(), &ItemLocks::default());
        assert_eq!(merged.overview, stored.overview);
        assert_eq!(merged.original_title, stored.original_title);
        assert_eq!(merged.production_year, stored.production_year);
        assert_eq!(merged.premiere_date, stored.premiere_date);
        assert_eq!(merged.genres_json, stored.genres_json);
        assert_eq!(merged.studios_json, stored.studios_json);
        assert_eq!(merged.people_json, stored.people_json);
        assert_eq!(merged.community_rating, stored.community_rating);
        assert_eq!(merged.official_rating, stored.official_rating);
    }

    #[test]
    fn guessed_name_does_not_replace_existing() {
        let stored = row();
        let mut scanned = bare_scan();
        scanned.production_year = Some(1999);
        let guessed = Guessed {
            name: true,
            production_year: true,
            sort_title_from_nfo: false,
        };
        let merged = merge_scanned(Some(&stored), scanned, guessed, &ItemLocks::default());
        assert_eq!(merged.name, "Stored");
        assert_eq!(merged.sort_name, "stored");
        assert_eq!(merged.production_year, Some(2001));
    }

    #[test]
    fn nfo_value_replaces_unlocked_field() {
        let stored = row();
        let mut scanned = bare_scan();
        scanned.name = "From NFO".into();
        scanned.sort_name = "from nfo".into();
        scanned.overview = Some("NFO overview".into());
        scanned.genres_json = r#"["Comedy"]"#.into();
        let merged = merge_scanned(Some(&stored), scanned, Guessed::default(), &ItemLocks::default());
        assert_eq!(merged.name, "From NFO");
        assert_eq!(merged.sort_name, "from nfo");
        assert_eq!(merged.overview.as_deref(), Some("NFO overview"));
        assert_eq!(merged.genres_json, r#"["Comedy"]"#);
    }

    #[test]
    fn nfo_sort_title_wins_over_derived() {
        let stored = row();
        let mut scanned = bare_scan();
        scanned.name = "The Thing".into();
        scanned.sort_name = "custom sort".into();
        let guessed = Guessed {
            sort_title_from_nfo: true,
            ..Default::default()
        };
        let merged = merge_scanned(Some(&stored), scanned, guessed, &ItemLocks::default());
        assert_eq!(merged.sort_name, "custom sort");
    }

    #[test]
    fn field_lock_keeps_existing() {
        let stored = row();
        let mut scanned = bare_scan();
        scanned.name = "From NFO".into();
        scanned.overview = Some("NFO overview".into());
        let locks = ItemLocks {
            is_locked: false,
            locked_fields: vec!["Name".into()],
        };
        let merged = merge_scanned(Some(&stored), scanned, Guessed::default(), &locks);
        assert_eq!(merged.name, "Stored");
        assert_eq!(merged.sort_name, "stored");
        assert_eq!(merged.overview.as_deref(), Some("NFO overview"));
    }

    #[test]
    fn item_lock_keeps_metadata_but_updates_streams() {
        let stored = row();
        let mut scanned = bare_scan();
        scanned.name = "From NFO".into();
        scanned.overview = Some("NFO overview".into());
        scanned.community_rating = Some(9.0);
        let locks = ItemLocks {
            is_locked: true,
            locked_fields: vec![],
        };
        let merged = merge_scanned(Some(&stored), scanned, Guessed::default(), &locks);
        assert_eq!(merged.name, "Stored");
        assert_eq!(merged.overview, stored.overview);
        assert_eq!(merged.community_rating, Some(7.0));
        assert_eq!(merged.media_streams_json, r#"[{"Index":0},{"Index":1}]"#);
        assert_eq!(merged.size_bytes, Some(20));
        assert_eq!(merged.runtime_ticks, Some(200));
    }

    #[test]
    fn missing_technical_data_keeps_existing() {
        let stored = row();
        let mut scanned = bare_scan();
        scanned.media_streams_json = "[]".into();
        scanned.container = None;
        scanned.size_bytes = None;
        scanned.runtime_ticks = None;
        let merged = merge_scanned(Some(&stored), scanned, guessed_name(), &ItemLocks::default());
        assert_eq!(merged.media_streams_json, stored.media_streams_json);
        assert_eq!(merged.container, stored.container);
        assert_eq!(merged.size_bytes, stored.size_bytes);
        assert_eq!(merged.runtime_ticks, stored.runtime_ticks);
    }

    #[test]
    fn date_created_kept() {
        let stored = row();
        let merged = merge_scanned(Some(&stored), bare_scan(), guessed_name(), &ItemLocks::default());
        assert_eq!(merged.date_created, stored.date_created);
        assert_eq!(merged.date_modified, "2030-01-01T00:00:00+00:00");
    }
}
