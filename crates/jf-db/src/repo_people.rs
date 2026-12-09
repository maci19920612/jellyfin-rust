//! People: `persons` and the `item_people` links.

use std::collections::BTreeMap;

use chrono::Utc;
use jf_model::make_sort_name;
use sqlx::{QueryBuilder, Sqlite};

use crate::models::{ItemAccess, ItemPersonRow, ItemRow, NewItemPerson, PersonRow};
use crate::repo::push_access_filter;
use crate::{new_id, normalize_id, Db};

/// A cast list in `people_json` (objects with `Name`, `Role`, `Type`, or plain names) as entries
/// to store.
pub fn people_from_json(raw: &str) -> Vec<NewItemPerson> {
    let Ok(serde_json::Value::Array(entries)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let text = |v: &serde_json::Value, keys: &[&str]| {
        keys.iter()
            .find_map(|k| v.get(*k).and_then(|x| x.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    entries
        .iter()
        .filter_map(|e| {
            let (name, kind, role) = match e {
                serde_json::Value::String(name) => (Some(name.trim().to_owned()).filter(|n| !n.is_empty()), None, None),
                _ => (text(e, &["Name", "name"]), text(e, &["Type", "type"]), text(e, &["Role", "role"])),
            };
            Some(NewItemPerson { name: name?, kind: kind.unwrap_or_else(|| "Actor".into()), role, ..Default::default() })
        })
        .collect()
}

impl Db {
    /// The person with this name (ignoring case), created if new.
    pub async fn upsert_person_by_name(&self, name: &str) -> Result<PersonRow, sqlx::Error> {
        let name = name.trim();
        sqlx::query(
            "INSERT INTO persons (id, name, sort_name, date_modified) VALUES (?, ?, ?, ?)
             ON CONFLICT DO NOTHING",
        )
        .bind(new_id())
        .bind(name)
        .bind(make_sort_name(name))
        .bind(Utc::now().to_rfc3339())
        .execute(self.pool())
        .await?;
        sqlx::query_as::<_, PersonRow>("SELECT * FROM persons WHERE name = ? COLLATE NOCASE")
            .bind(name)
            .fetch_one(self.pool())
            .await
    }

    pub async fn get_person(&self, id: &str) -> Result<Option<PersonRow>, sqlx::Error> {
        sqlx::query_as::<_, PersonRow>("SELECT * FROM persons WHERE id = ?")
            .bind(normalize_id(id))
            .fetch_optional(self.pool())
            .await
    }

    pub async fn get_person_by_name(&self, name: &str) -> Result<Option<PersonRow>, sqlx::Error> {
        sqlx::query_as::<_, PersonRow>("SELECT * FROM persons WHERE name = ? COLLATE NOCASE")
            .bind(name.trim())
            .fetch_optional(self.pool())
            .await
    }

    /// Replaces the item's cast links with `people`, in order (their positions match the
    /// item's `people_json`). Provider ids are added to each person's ids they lack.
    pub async fn set_item_people(&self, item_id: &str, people: &[NewItemPerson]) -> Result<(), sqlx::Error> {
        let item_id = normalize_id(item_id);
        let mut persons = Vec::with_capacity(people.len());
        for p in people {
            let mut person = self.upsert_person_by_name(&p.name).await?;
            let mut ids = person.provider_ids();
            let before = ids.len();
            for (k, v) in &p.provider_ids {
                ids.entry(k.clone()).or_insert_with(|| v.clone());
            }
            if ids.len() != before {
                person.provider_ids_json = serde_json::to_string(&ids).unwrap_or_else(|_| "{}".into());
                sqlx::query("UPDATE persons SET provider_ids_json = ? WHERE id = ?")
                    .bind(&person.provider_ids_json)
                    .bind(&person.id)
                    .execute(self.pool())
                    .await?;
            }
            persons.push(person.id);
        }
        let mut tx = self.pool().begin().await?;
        sqlx::query("DELETE FROM item_people WHERE item_id = ?").bind(&item_id).execute(&mut *tx).await?;
        for (n, (p, person_id)) in people.iter().zip(&persons).enumerate() {
            sqlx::query("INSERT INTO item_people (item_id, person_id, kind, role, sort_order) VALUES (?, ?, ?, ?, ?)")
                .bind(&item_id)
                .bind(person_id)
                .bind(&p.kind)
                .bind(&p.role)
                .bind(n as i64)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await
    }

    /// The item's cast in order, with each person.
    pub async fn item_people(&self, item_id: &str) -> Result<Vec<(ItemPersonRow, PersonRow)>, sqlx::Error> {
        let links = sqlx::query_as::<_, ItemPersonRow>("SELECT * FROM item_people WHERE item_id = ? ORDER BY sort_order")
            .bind(normalize_id(item_id))
            .fetch_all(self.pool())
            .await?;
        let mut out = Vec::with_capacity(links.len());
        for link in links {
            if let Some(person) = self.get_person(&link.person_id).await? {
                out.push((link, person));
            }
        }
        Ok(out)
    }

    /// The items (with files) a person appears in that `access` allows, newest first.
    pub async fn items_for_person(&self, person_id: &str, access: Option<&ItemAccess>) -> Result<Vec<ItemRow>, sqlx::Error> {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT i.* FROM items i WHERE i.is_virtual = 0
             AND i.id IN (SELECT ip.item_id FROM item_people ip WHERE ip.person_id = ",
        );
        qb.push_bind(normalize_id(person_id)).push(")");
        if let Some(access) = access {
            push_access_filter(&mut qb, access);
        }
        qb.push(" ORDER BY COALESCE(i.production_year, 0) DESC, i.sort_name ASC");
        qb.build_query_as().fetch_all(self.pool()).await
    }

    /// Whether the person appears in an item `access` allows.
    pub async fn person_visible(&self, person_id: &str, access: Option<&ItemAccess>) -> Result<bool, sqlx::Error> {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT COUNT(*) FROM items i WHERE i.is_virtual = 0
             AND i.id IN (SELECT ip.item_id FROM item_people ip WHERE ip.person_id = ",
        );
        qb.push_bind(normalize_id(person_id)).push(")");
        if let Some(access) = access {
            push_access_filter(&mut qb, access);
        }
        let n: i64 = qb.build_query_scalar().fetch_one(self.pool()).await?;
        Ok(n > 0)
    }

    /// People who appear in an item `access` allows, by sort name, with the total count.
    pub async fn list_persons(
        &self,
        search: Option<&str>,
        start: i64,
        limit: Option<i64>,
        access: Option<&ItemAccess>,
    ) -> Result<(Vec<PersonRow>, i64), sqlx::Error> {
        let build = |select: &str| {
            let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(select);
            qb.push(
                " FROM persons p WHERE EXISTS (SELECT 1 FROM item_people ip JOIN items i ON i.id = ip.item_id
                  WHERE ip.person_id = p.id AND i.is_virtual = 0",
            );
            if let Some(access) = access {
                push_access_filter(&mut qb, access);
            }
            qb.push(")");
            if let Some(term) = search.map(str::trim).filter(|t| !t.is_empty()) {
                let escaped = term.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
                qb.push(" AND p.name LIKE ").push_bind(format!("%{escaped}%")).push(" ESCAPE '\\'");
            }
            qb
        };
        let total: i64 = build("SELECT COUNT(*)").build_query_scalar().fetch_one(self.pool()).await?;
        let mut qb = build("SELECT p.*");
        qb.push(" ORDER BY p.sort_name ASC, p.name ASC LIMIT ")
            .push_bind(limit.unwrap_or(-1))
            .push(" OFFSET ")
            .push_bind(start.max(0));
        let rows = qb.build_query_as().fetch_all(self.pool()).await?;
        Ok((rows, total))
    }

    /// Stores a person's metadata (biography, dates, birthplace, ids, photo path).
    pub async fn update_person_metadata(&self, p: &PersonRow) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE persons SET overview = ?, birth_date = ?, death_date = ?, production_locations_json = ?,
             provider_ids_json = ?, primary_image_path = ?, date_modified = ? WHERE id = ?",
        )
        .bind(&p.overview)
        .bind(&p.birth_date)
        .bind(&p.death_date)
        .bind(&p.production_locations_json)
        .bind(&p.provider_ids_json)
        .bind(&p.primary_image_path)
        .bind(Utc::now().to_rfc3339())
        .bind(normalize_id(&p.id))
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// People whose provider id `key` is `value`.
    pub async fn find_persons_by_provider_id(&self, key: &str, value: &str) -> Result<Vec<PersonRow>, sqlx::Error> {
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(sqlx::Error::Protocol(format!("invalid provider id key {key:?}")));
        }
        sqlx::query_as::<_, PersonRow>("SELECT * FROM persons WHERE json_extract(provider_ids_json, '$.' || ?) = ?")
            .bind(key)
            .bind(value)
            .fetch_all(self.pool())
            .await
    }

    /// Notes that providers were asked about the person now.
    pub async fn mark_person_refreshed(&self, id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE persons SET last_refreshed = ? WHERE id = ?")
            .bind(Utc::now().to_rfc3339())
            .bind(normalize_id(id))
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Links the cast of every item that has a `people_json` cast but no links yet; returns how
    /// many items it linked. Safe to run again.
    pub async fn migrate_people_json(&self) -> Result<u64, sqlx::Error> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, people_json FROM items i WHERE people_json NOT IN ('', '[]')
             AND NOT EXISTS (SELECT 1 FROM item_people ip WHERE ip.item_id = i.id)",
        )
        .fetch_all(self.pool())
        .await?;
        let mut linked = 0;
        for (id, raw) in rows {
            let people = people_from_json(&raw);
            if !people.is_empty() {
                self.set_item_people(&id, &people).await?;
                linked += 1;
            }
        }
        Ok(linked)
    }

    /// Links an item's cast from its `people_json`, with provider ids by position.
    pub async fn link_item_people(&self, item: &ItemRow, ids: &[BTreeMap<String, String>]) -> Result<(), sqlx::Error> {
        let mut people = people_from_json(&item.people_json);
        for (p, ids) in people.iter_mut().zip(ids) {
            p.provider_ids = ids.clone();
        }
        self.set_item_people(&item.id, &people).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_cast_formats() {
        let people = people_from_json(r#"[{"Name":"Ada","Role":"Captain","Type":"Actor"},{"Name":"Cleo","Type":"Director"},{"Name":" "}]"#);
        let got: Vec<(&str, &str, Option<&str>)> = people.iter().map(|p| (p.name.as_str(), p.kind.as_str(), p.role.as_deref())).collect();
        assert_eq!(got, [("Ada", "Actor", Some("Captain")), ("Cleo", "Director", None)]);
        let names = people_from_json(r#"["Ada", "Bea"]"#);
        assert_eq!(names[1].kind, "Actor");
        assert!(people_from_json("not json").is_empty());
    }
}
