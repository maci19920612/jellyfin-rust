//! Upstream users: matched by name, or created with an empty password.

use std::collections::HashMap;

use chrono::Utc;
use jf_db::{new_id, Db, UserRow};

use crate::paths::{convert_date, normalize_guid};
use crate::report::ImportReport;
use crate::upstream::Upstream;

const PERMISSION_IS_ADMINISTRATOR: i64 = 0;
const PERMISSION_IS_HIDDEN: i64 = 1;
const PERMISSION_IS_DISABLED: i64 = 2;
const PERMISSION_ENABLE_ALL_FOLDERS: i64 = 16;
const PREFERENCE_ENABLED_FOLDERS: i64 = 5;

/// A user as upstream has it.
#[derive(Debug, Clone)]
pub(crate) struct UpstreamUser {
    pub id: String,
    pub name: String,
    pub max_parental_rating: Option<i32>,
    pub last_login: Option<String>,
    pub last_activity: Option<String>,
    pub is_admin: bool,
    pub is_hidden: bool,
    pub is_disabled: bool,
    pub enable_all_folders: bool,
    /// Normalized IDs of upstream library folders.
    pub enabled_folders: Vec<String>,
}

/// Which jellyfin-rust user an upstream user became.
#[derive(Debug, Clone)]
pub(crate) struct UserMapping {
    pub local_id: String,
    /// Created by this import (rather than an existing user with the same name).
    pub created: bool,
    pub upstream: UpstreamUser,
}

#[derive(Debug, Default)]
pub(crate) struct Users {
    /// Upstream user ID (normalized) → mapping.
    pub by_upstream_id: HashMap<String, UserMapping>,
    pub admin_created: bool,
}

impl Users {
    pub fn local_id(&self, upstream_id: &str) -> Option<&str> {
        self.by_upstream_id
            .get(&normalize_guid(upstream_id))
            .map(|m| m.local_id.as_str())
    }
}

/// `Users` columns: Id, Username, MaxParentalRatingScore, LastLoginDate, LastActivityDate.
type UserColumns = (String, String, Option<i64>, Option<String>, Option<String>);

async fn read_users(up: &Upstream) -> anyhow::Result<Vec<UpstreamUser>> {
    let rows: Vec<UserColumns> = sqlx::query_as(
        "SELECT Id, Username, MaxParentalRatingScore, LastLoginDate, LastActivityDate
         FROM Users ORDER BY Username",
    )
    .fetch_all(&up.pool)
    .await?;
    let permissions: Vec<(Option<String>, i64, i64)> =
        sqlx::query_as("SELECT UserId, Kind, Value FROM Permissions")
            .fetch_all(&up.pool)
            .await?;
    let preferences: Vec<(Option<String>, String)> =
        sqlx::query_as("SELECT UserId, Value FROM Preferences WHERE Kind = ?")
            .bind(PREFERENCE_ENABLED_FOLDERS)
            .fetch_all(&up.pool)
            .await?;

    Ok(rows
        .into_iter()
        .map(|(id, name, max_rating, last_login, last_activity)| {
            let id = normalize_guid(&id);
            let has = |kind: i64| {
                permissions.iter().any(|(uid, k, v)| {
                    *k == kind && *v != 0 && uid.as_deref().map(normalize_guid).as_deref() == Some(&id)
                })
            };
            let enabled_folders = preferences
                .iter()
                .filter(|(uid, _)| uid.as_deref().map(normalize_guid).as_deref() == Some(&id))
                .flat_map(|(_, v)| v.split(','))
                .map(normalize_guid)
                .filter(|g| !g.is_empty())
                .collect();
            UpstreamUser {
                max_parental_rating: max_rating.and_then(|r| i32::try_from(r).ok()),
                last_login: last_login.as_deref().and_then(convert_date),
                last_activity: last_activity.as_deref().and_then(convert_date),
                is_admin: has(PERMISSION_IS_ADMINISTRATOR),
                is_hidden: has(PERMISSION_IS_HIDDEN),
                is_disabled: has(PERMISSION_IS_DISABLED),
                enable_all_folders: has(PERMISSION_ENABLE_ALL_FOLDERS),
                enabled_folders,
                id,
                name,
            }
        })
        .collect())
}

/// Matches upstream users to jellyfin-rust users by name (ignoring case) and creates the rest
/// with an empty password, upstream's ID when it is free, and upstream's flags. Library access
/// and parental limits are written later, once library IDs are known.
pub(crate) async fn import_users(
    db: &Db,
    up: &Upstream,
    dry_run: bool,
    report: &mut ImportReport,
) -> anyhow::Result<Users> {
    let local = db.list_users().await?;
    let mut users = Users::default();
    for u in read_users(up).await? {
        if let Some(existing) = local.iter().find(|l| l.name.eq_ignore_ascii_case(&u.name)) {
            report.users_merged += 1;
            users.by_upstream_id.insert(
                u.id.clone(),
                UserMapping {
                    local_id: existing.id.clone(),
                    created: false,
                    upstream: u,
                },
            );
            continue;
        }
        report.users_created += 1;
        let mut row = UserRow {
            id: u.id.clone(),
            name: u.name.clone(),
            password_hash: String::new(),
            is_admin: u.is_admin,
            is_disabled: u.is_disabled,
            is_hidden: u.is_hidden,
            enable_all_folders: u.enable_all_folders,
            enabled_folders: "[]".into(),
            max_parental_rating: None,
            created_at: Utc::now().to_rfc3339(),
            last_login_date: u.last_login.clone(),
            last_activity_date: u.last_activity.clone(),
            display_missing_episodes: false,
        };
        if !dry_run && !db.insert_user(&row).await? {
            row.id = new_id();
            if !db.insert_user(&row).await? {
                anyhow::bail!("could not create user {:?}", u.name);
            }
        }
        if u.is_admin && !u.is_disabled {
            users.admin_created = true;
            report.admins_without_password.push(u.name.clone());
        }
        users.by_upstream_id.insert(
            u.id.clone(),
            UserMapping {
                local_id: jf_db::normalize_id(&row.id),
                created: true,
                upstream: u,
            },
        );
    }
    Ok(users)
}

const COLLECTION_FOLDER: &str = "MediaBrowser.Controller.Entities.CollectionFolder";

/// Gives the users this import created upstream's library access and parental limit.
/// Upstream library IDs map to jellyfin-rust libraries through the library's name (the last
/// component of upstream's library folder path); unknown ones are dropped and counted.
pub(crate) async fn apply_access(
    db: &Db,
    src: &crate::upstream::Source,
    users: &Users,
    libraries: &crate::libraries::Libraries,
    report: &mut ImportReport,
) -> anyhow::Result<()> {
    let folders: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT Id, Path FROM BaseItems WHERE Type = ?")
            .bind(COLLECTION_FOLDER)
            .fetch_all(&src.up.pool)
            .await?;
    let library_by_folder: HashMap<String, &String> = folders
        .into_iter()
        .filter_map(|(id, path)| {
            let mapped = src.mapper.map(&path?);
            let name = mapped.trim_end_matches('/').rsplit('/').next()?.to_lowercase();
            Some((normalize_guid(&id), libraries.id_by_name.get(&name)?))
        })
        .collect();

    for m in users.by_upstream_id.values().filter(|m| m.created) {
        let u = &m.upstream;
        let mut ids: Vec<String> = Vec::new();
        if !u.enable_all_folders {
            for folder in &u.enabled_folders {
                match library_by_folder.get(folder) {
                    Some(id) if !ids.contains(id) => ids.push((*id).clone()),
                    Some(_) => {}
                    None => report.folders_dropped += 1,
                }
            }
        }
        db.update_user_policy(
            &m.local_id,
            u.is_admin,
            u.is_disabled,
            u.is_hidden,
            u.enable_all_folders,
            &ids,
            u.max_parental_rating,
        )
        .await?;
    }
    Ok(())
}
