//! A synthetic upstream Jellyfin 10.11 data folder and the media it points at.
//!
//! Every name, path and ID here is made up. Upstream paths start with `/media`, which the
//! tests map to the temporary media folder with `--map-path`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use jf_import::{ImportOptions, PathMap};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};

pub const ALICE: &str = "A11CE000-0000-0000-0000-000000000001";
pub const BOB: &str = "B0B00000-0000-0000-0000-000000000002";
pub const LIB_MOVIES: &str = "C0000000-0000-0000-0000-000000000011";
pub const LIB_SHOWS: &str = "C0000000-0000-0000-0000-000000000012";
pub const ALPHA: &str = "A0000000-0000-0000-0000-000000000101";
pub const BETA: &str = "A0000000-0000-0000-0000-000000000102";
pub const GHOST: &str = "A0000000-0000-0000-0000-000000000103";
pub const GAMMA: &str = "A0000000-0000-0000-0000-000000000201";
pub const GAMMA_E01: &str = "A0000000-0000-0000-0000-000000000202";
pub const GAMMA_E02: &str = "A0000000-0000-0000-0000-000000000203";
pub const GAMMA_S01: &str = "A0000000-0000-0000-0000-000000000204";
pub const ROAD_TRIP: &str = "A0000000-0000-0000-0000-000000000301";
pub const SAGA: &str = "A0000000-0000-0000-0000-000000000302";
pub const ORPHAN_LIST: &str = "A0000000-0000-0000-0000-000000000303";
pub const PLACEHOLDER: &str = "00000000-0000-0000-0000-000000000001";
/// Upstream segment provider ids (an MD5 of the provider's name; these are made up).
pub const SEGMENTS_PLUGIN: &str = "5e6e0000000000000000000000000001";
pub const CHAPTERS_PLUGIN: &str = "5e6e0000000000000000000000000002";
pub const E01_INTRO: &str = "D0000000-0000-0000-0000-000000000601";

/// Where playlist and collection members are stored upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedChildrenIn {
    /// 10.11: `LinkedChildren` inside the `Data` JSON of the playlist row.
    DataJson,
    /// Newer upstream: the `LinkedChildren` table.
    Table,
}

pub struct Fixture {
    pub root: PathBuf,
    /// The upstream data folder (`--from`).
    pub from: PathBuf,
    /// jellyfin-rust's media folder.
    pub media: PathBuf,
    /// jellyfin-rust's data folder.
    pub data: PathBuf,
    /// A folder outside the media folder that one upstream library points at.
    pub elsewhere: PathBuf,
}

impl Fixture {
    pub fn alpha_file(&self) -> PathBuf {
        self.media.join("movies/Alpha (2001)/Alpha (2001).mkv")
    }
    pub fn beta_file(&self) -> PathBuf {
        self.media.join("movies/Beta (2002)/Beta (2002).mkv")
    }
    pub fn beta_art(&self) -> PathBuf {
        self.media.join("movies/Beta (2002)/art/beta-bd.jpg")
    }
    pub fn gamma_dir(&self) -> PathBuf {
        self.media.join("shows/Gamma")
    }
    pub fn e01_file(&self) -> PathBuf {
        self.media.join("shows/Gamma/Season 01/Gamma S01E01.mkv")
    }
    pub fn e02_file(&self) -> PathBuf {
        self.media.join("shows/Gamma/Season 01/Gamma S01E02.mkv")
    }
    pub fn alpha_poster(&self) -> PathBuf {
        self.from.join("metadata/library/a0/alpha/poster.jpg")
    }

    pub fn options(&self) -> ImportOptions {
        ImportOptions {
            from: self.from.clone(),
            metadata_dir: None,
            path_maps: vec![PathMap {
                from: "/media".into(),
                to: self.media.to_string_lossy().to_string(),
            }],
            media_dir: self.media.clone(),
            data_dir: self.data.clone(),
            no_metadata: false,
            dry_run: false,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

const SCHEMA: &str = r#"
CREATE TABLE Users (
    Id TEXT NOT NULL PRIMARY KEY, Username TEXT NOT NULL, Password TEXT,
    MaxParentalRatingScore INTEGER, LastLoginDate TEXT, LastActivityDate TEXT,
    InternalId INTEGER NOT NULL DEFAULT 0);
CREATE TABLE Permissions (
    Id INTEGER PRIMARY KEY AUTOINCREMENT, UserId TEXT, Kind INTEGER NOT NULL,
    Value INTEGER NOT NULL, RowVersion INTEGER NOT NULL DEFAULT 0);
CREATE TABLE Preferences (
    Id INTEGER PRIMARY KEY AUTOINCREMENT, UserId TEXT, Kind INTEGER NOT NULL,
    Value TEXT NOT NULL, RowVersion INTEGER NOT NULL DEFAULT 0);
CREATE TABLE BaseItems (
    Id TEXT NOT NULL PRIMARY KEY, Type TEXT NOT NULL, Data TEXT, Path TEXT, Name TEXT,
    ForcedSortName TEXT, OriginalTitle TEXT, Overview TEXT, ProductionYear INTEGER,
    PremiereDate TEXT, CommunityRating REAL, OfficialRating TEXT, Genres TEXT, Studios TEXT,
    DateCreated TEXT, IsLocked INTEGER NOT NULL DEFAULT 0, MediaType TEXT, ParentId TEXT,
    OwnerId TEXT);
CREATE TABLE BaseItemImageInfos (
    Id TEXT NOT NULL PRIMARY KEY, Path TEXT NOT NULL, DateModified TEXT,
    ImageType INTEGER NOT NULL, Width INTEGER NOT NULL DEFAULT 0,
    Height INTEGER NOT NULL DEFAULT 0, Blurhash BLOB, ItemId TEXT NOT NULL);
CREATE TABLE BaseItemMetadataFields (
    Id INTEGER NOT NULL, ItemId TEXT NOT NULL, PRIMARY KEY (Id, ItemId));
CREATE TABLE Peoples (Id TEXT NOT NULL PRIMARY KEY, Name TEXT NOT NULL, PersonType TEXT);
CREATE TABLE PeopleBaseItemMap (
    Role TEXT, ItemId TEXT NOT NULL, PeopleId TEXT NOT NULL, SortOrder INTEGER,
    ListOrder INTEGER, PRIMARY KEY (ItemId, PeopleId, Role));
CREATE TABLE UserData (
    CustomDataKey TEXT NOT NULL, UserId TEXT NOT NULL, ItemId TEXT NOT NULL, Rating REAL,
    PlaybackPositionTicks INTEGER NOT NULL DEFAULT 0, PlayCount INTEGER NOT NULL DEFAULT 0,
    IsFavorite INTEGER NOT NULL DEFAULT 0, LastPlayedDate TEXT,
    Played INTEGER NOT NULL DEFAULT 0, AudioStreamIndex INTEGER,
    SubtitleStreamIndex INTEGER, Likes INTEGER,
    PRIMARY KEY (ItemId, UserId, CustomDataKey));
CREATE TABLE MediaSegments (
    Id TEXT NOT NULL PRIMARY KEY, ItemId TEXT NOT NULL, Type INTEGER NOT NULL,
    EndTicks INTEGER NOT NULL, StartTicks INTEGER NOT NULL, SegmentProviderId TEXT NOT NULL);
"#;

const LINKED_CHILDREN_TABLE: &str = r#"
CREATE TABLE LinkedChildren (
    ParentId TEXT NOT NULL, ChildId TEXT NOT NULL, SortOrder INTEGER,
    ChildType INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (ParentId, ChildId));
"#;

const MOVIE: &str = "MediaBrowser.Controller.Entities.Movies.Movie";
const EPISODE: &str = "MediaBrowser.Controller.Entities.TV.Episode";
const SERIES: &str = "MediaBrowser.Controller.Entities.TV.Series";
const SEASON: &str = "MediaBrowser.Controller.Entities.TV.Season";
const COLLECTION_FOLDER: &str = "MediaBrowser.Controller.Entities.CollectionFolder";
const PLAYLIST: &str = "MediaBrowser.Controller.Playlists.Playlist";
const BOX_SET: &str = "MediaBrowser.Controller.Entities.Movies.BoxSet";

/// Builds the upstream data folder, the media files and an empty jellyfin-rust data folder.
pub async fn build(variant: LinkedChildrenIn) -> Fixture {
    let root = std::env::temp_dir().join(format!("jf-import-{}", uuid::Uuid::new_v4().simple()));
    let fx = Fixture {
        from: root.join("upstream"),
        media: root.join("media"),
        data: root.join("app_data"),
        elsewhere: root.join("elsewhere"),
        root,
    };
    std::fs::create_dir_all(&fx.data).unwrap();
    std::fs::create_dir_all(&fx.elsewhere).unwrap();

    // Media.
    for f in [fx.alpha_file(), fx.beta_file(), fx.e01_file(), fx.e02_file()] {
        write(&f, b"dummy");
    }
    write(&fx.beta_art(), b"beta-backdrop");
    write(&fx.alpha_poster(), b"alpha-poster");
    write(&fx.elsewhere.join("logo.png"), b"not-media");

    // Library definitions.
    let lib = fx.from.join("root/default");
    write(&lib.join("Movies/movies.mblink"), b"/media/movies");
    write(&lib.join("Movies/movies.collection"), b"");
    write(&lib.join("Shows/shows.mblink"), b"/media/shows\n");
    write(&lib.join("Shows/tvshows.collection"), b"");
    write(
        &lib.join("Outside/outside.mblink"),
        fx.elsewhere.to_string_lossy().as_bytes(),
    );

    // Database.
    let db_path = fx.from.join("data/jellyfin.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let mut conn = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    sqlx::raw_sql(SCHEMA).execute(&mut conn).await.unwrap();
    if variant == LinkedChildrenIn::Table {
        sqlx::raw_sql(LINKED_CHILDREN_TABLE).execute(&mut conn).await.unwrap();
    }

    let users = format!(
        r#"
INSERT INTO Users (Id, Username, Password, MaxParentalRatingScore, LastLoginDate, LastActivityDate)
VALUES ('{ALICE}', 'alice', '$PBKDF2-SHA512$iterations=210000$00$00', NULL,
        '2024-07-01 08:00:00', '2024-07-02 09:00:00'),
       ('{BOB}', 'bob', NULL, 13, NULL, NULL);
INSERT INTO Permissions (UserId, Kind, Value) VALUES
    ('{ALICE}', 0, 1), ('{ALICE}', 1, 0), ('{ALICE}', 2, 0), ('{ALICE}', 16, 1),
    ('{BOB}', 0, 0), ('{BOB}', 1, 1), ('{BOB}', 2, 0), ('{BOB}', 16, 0);
INSERT INTO Preferences (UserId, Kind, Value) VALUES
    ('{BOB}', 5, '{lib_movies_lower},deadbeef-0000-0000-0000-000000000000');
"#,
        lib_movies_lower = LIB_MOVIES.to_lowercase()
    );
    sqlx::raw_sql(&users).execute(&mut conn).await.unwrap();

    let outside_logo = fx.elsewhere.join("logo.png").to_string_lossy().to_string();
    let items = format!(
        r#"
INSERT INTO BaseItems (Id, Type, Path, Name) VALUES
    ('{LIB_MOVIES}', '{COLLECTION_FOLDER}', '/config/root/default/Movies', 'Movies'),
    ('{LIB_SHOWS}', '{COLLECTION_FOLDER}', '/config/root/default/Shows', 'Shows');
INSERT INTO BaseItems (Id, Type, Path, Name, ForcedSortName, OriginalTitle, Overview,
    ProductionYear, PremiereDate, CommunityRating, OfficialRating, Genres, Studios,
    DateCreated, IsLocked, MediaType)
VALUES ('{ALPHA}', '{MOVIE}', '/media/movies/Alpha (2001)/Alpha (2001).mkv', 'Alpha Edited',
    'Alpha Sort', 'Alpha Original', 'Alpha overview from upstream', 2001,
    '2001-05-06 00:00:00', 7.5, 'PG-13', 'Drama|Sci-Fi', 'Studio One',
    '2020-01-02 03:04:05.1234567', 1, 'Video');
INSERT INTO BaseItems (Id, Type, Path, Name, Overview, DateCreated, MediaType) VALUES
    ('{BETA}', '{MOVIE}', '/media/movies/Beta (2002)/Beta (2002).mkv', 'Beta',
     'Beta overview from upstream', '2021-03-04 05:06:07', 'Video'),
    ('{GHOST}', '{MOVIE}', '/media/movies/Ghost/Ghost.mkv', 'Ghost', NULL,
     '2021-03-04 05:06:07', 'Video'),
    ('{GAMMA}', '{SERIES}', '/media/shows/Gamma', 'Gamma', 'Gamma series overview',
     '2019-01-01 00:00:00', NULL),
    ('{GAMMA_S01}', '{SEASON}', '/media/shows/Gamma/Season 01', 'Season 1', NULL,
     '2019-01-01 00:00:00', NULL),
    ('{GAMMA_E01}', '{EPISODE}', '/media/shows/Gamma/Season 01/Gamma S01E01.mkv', 'Pilot',
     NULL, '2019-01-01 00:00:00', 'Video'),
    ('{GAMMA_E02}', '{EPISODE}', '/media/shows/Gamma/Season 01/Gamma S01E02.mkv', NULL,
     NULL, '2019-01-01 00:00:00', 'Video');
INSERT INTO BaseItemMetadataFields (Id, ItemId) VALUES (5, '{BETA}'), (6, '{BETA}'), (4, '{BETA}');
INSERT INTO BaseItemImageInfos (Id, Path, ImageType, ItemId) VALUES
    ('E0000000-0000-0000-0000-000000000501', '%MetadataPath%/library/a0/alpha/missing.jpg', 0, '{ALPHA}'),
    ('E0000000-0000-0000-0000-000000000502', '%MetadataPath%/library/a0/alpha/poster.jpg', 0, '{ALPHA}'),
    ('E0000000-0000-0000-0000-000000000503', '/media/movies/Beta (2002)/art/beta-bd.jpg', 2, '{BETA}'),
    ('E0000000-0000-0000-0000-000000000504', '%MetadataPath%/library/a0/alpha/disc.png', 1, '{ALPHA}'),
    ('E0000000-0000-0000-0000-000000000505', '{outside_logo}', 4, '{BETA}');
INSERT INTO Peoples (Id, Name, PersonType) VALUES
    ('F0000000-0000-0000-0000-000000000401', 'Actor One', 'Actor'),
    ('F0000000-0000-0000-0000-000000000402', 'Director One', 'Director');
INSERT INTO PeopleBaseItemMap (Role, ItemId, PeopleId, SortOrder, ListOrder) VALUES
    ('', '{ALPHA}', 'F0000000-0000-0000-0000-000000000402', 1, 0),
    ('Hero', '{ALPHA}', 'F0000000-0000-0000-0000-000000000401', 0, 0);
INSERT INTO UserData (CustomDataKey, UserId, ItemId, PlaybackPositionTicks, PlayCount,
    IsFavorite, LastPlayedDate, Played) VALUES
    ('alpha-key', '{ALICE}', '{ALPHA}', 0, 2, 0, '2024-05-01 10:00:00', 1),
    ('alpha-key-old', '{ALICE}', '{ALPHA}', 500, 1, 0, '2023-01-01 00:00:00', 0),
    ('e01-key', '{ALICE}', '{GAMMA_E01}', 6000000000, 0, 0, '2024-06-01 12:00:00', 0),
    ('gamma-key', '{ALICE}', '{GAMMA}', 0, 0, 1, NULL, 0),
    ('beta-key', '{BOB}', '{BETA}', 0, 0, 1, NULL, 0),
    ('ghost-key', '{ALICE}', '{GHOST}', 0, 1, 0, '2024-01-01 00:00:00', 1),
    ('detached', '{ALICE}', '{PLACEHOLDER}', 0, 1, 0, '2024-01-01 00:00:00', 1);
INSERT INTO MediaSegments (Id, ItemId, Type, StartTicks, EndTicks, SegmentProviderId) VALUES
    ('{E01_INTRO}', '{GAMMA_E01}', 5, 200000000, 500000000, '{SEGMENTS_PLUGIN}'),
    ('D0000000-0000-0000-0000-000000000602', '{GAMMA_E01}', 4, 15000000000, 17000000000, '{SEGMENTS_PLUGIN}'),
    ('D0000000-0000-0000-0000-000000000603', '{ALPHA}', 3, 0, 300000000, '{CHAPTERS_PLUGIN}'),
    ('D0000000-0000-0000-0000-000000000604', '{GHOST}', 5, 0, 300000000, '{SEGMENTS_PLUGIN}'),
    ('D0000000-0000-0000-0000-000000000605', '{BETA}', 9, 0, 300000000, '{SEGMENTS_PLUGIN}'),
    ('D0000000-0000-0000-0000-000000000606', '{BETA}', 5, 300000000, 300000000, '{SEGMENTS_PLUGIN}');
"#
    );
    sqlx::raw_sql(&items).execute(&mut conn).await.unwrap();

    let alice_lower = ALICE.to_lowercase();
    let alpha_n = ALPHA.replace('-', "").to_lowercase();
    let (road_trip_data, saga_data) = match variant {
        LinkedChildrenIn::DataJson => (
            format!(
                r#"{{"OwnerUserId":"{alice_lower}","LinkedChildren":[{{"Path":"/media/shows/Gamma/Season 01/Gamma S01E02.mkv","Type":"Manual"}},{{"ItemId":"{alpha_n}","Type":"Manual"}},{{"Path":"/media/movies/Ghost/Ghost.mkv","Type":"Manual"}}]}}"#
            ),
            format!(
                r#"{{"LinkedChildren":[{{"ItemId":"{ALPHA}"}},{{"ItemId":"{BETA}"}}]}}"#
            ),
        ),
        LinkedChildrenIn::Table => (
            format!(r#"{{"OwnerUserId":"{alice_lower}"}}"#),
            "{}".to_string(),
        ),
    };
    let lists = format!(
        r#"
INSERT INTO BaseItems (Id, Type, Path, Name, MediaType, Data) VALUES
    ('{ROAD_TRIP}', '{PLAYLIST}', '%AppDataPath%/playlists/Road Trip', 'Road Trip', 'Video',
     '{road_trip_data}'),
    ('{SAGA}', '{BOX_SET}', '%MetadataPath%/collections/Saga [boxset]', 'Saga', NULL,
     '{saga_data}'),
    ('{ORPHAN_LIST}', '{PLAYLIST}', '%AppDataPath%/playlists/Orphan', 'Orphan List', 'Video',
     '{{"OwnerUserId":"ffffffff-0000-0000-0000-000000000000"}}');
"#
    );
    sqlx::raw_sql(&lists).execute(&mut conn).await.unwrap();
    if variant == LinkedChildrenIn::Table {
        let rows = format!(
            r#"
INSERT INTO LinkedChildren (ParentId, ChildId, SortOrder) VALUES
    ('{ROAD_TRIP}', '{GAMMA_E02}', 0), ('{ROAD_TRIP}', '{ALPHA}', 1),
    ('{ROAD_TRIP}', '{GHOST}', 2), ('{SAGA}', '{ALPHA}', 0), ('{SAGA}', '{BETA}', 1);
"#
        );
        sqlx::raw_sql(&rows).execute(&mut conn).await.unwrap();
    }
    conn.close().await.unwrap();
    fx
}
