//! Persisted last-run records for scheduled tasks (`scheduled_task_runs`).

use sqlx::FromRow;

use crate::Db;

/// The last execution result stored for a scheduled task.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ScheduledTaskRunRow {
    pub task_id: String,
    pub name: String,
    pub key: String,
    pub start_time_utc: String,
    pub end_time_utc: String,
    pub status: String,
    pub error_message: Option<String>,
}

impl Db {
    /// Stores or replaces the last execution result of a scheduled task.
    pub async fn upsert_scheduled_task_run(
        &self,
        row: &ScheduledTaskRunRow,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO scheduled_task_runs (
                task_id, name, key, start_time_utc, end_time_utc, status, error_message
             )
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(task_id) DO UPDATE SET
                name = excluded.name,
                key = excluded.key,
                start_time_utc = excluded.start_time_utc,
                end_time_utc = excluded.end_time_utc,
                status = excluded.status,
                error_message = excluded.error_message",
        )
        .bind(&row.task_id)
        .bind(&row.name)
        .bind(&row.key)
        .bind(&row.start_time_utc)
        .bind(&row.end_time_utc)
        .bind(&row.status)
        .bind(&row.error_message)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Returns all persisted scheduled task run records.
    pub async fn list_scheduled_task_runs(&self) -> Result<Vec<ScheduledTaskRunRow>, sqlx::Error> {
        sqlx::query_as::<_, ScheduledTaskRunRow>(
            "SELECT task_id, name, key, start_time_utc, end_time_utc, status, error_message
             FROM scheduled_task_runs
             ORDER BY task_id",
        )
        .fetch_all(self.pool())
        .await
    }

    /// Returns the persisted last run record of one scheduled task.
    pub async fn get_scheduled_task_run(
        &self,
        task_id: &str,
    ) -> Result<Option<ScheduledTaskRunRow>, sqlx::Error> {
        sqlx::query_as::<_, ScheduledTaskRunRow>(
            "SELECT task_id, name, key, start_time_utc, end_time_utc, status, error_message
             FROM scheduled_task_runs
             WHERE task_id = ?",
        )
        .bind(task_id)
        .fetch_optional(self.pool())
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect_in_memory;

    #[tokio::test]
    async fn task_runs_persist_and_overwrite() {
        let db = connect_in_memory().await.unwrap();
        assert!(db.list_scheduled_task_runs().await.unwrap().is_empty());

        let first = ScheduledTaskRunRow {
            task_id: "RefreshLibrary".into(),
            name: "Scan Media Library".into(),
            key: "RefreshLibrary".into(),
            start_time_utc: "2026-12-30T01:00:00Z".into(),
            end_time_utc: "2026-12-30T01:01:00Z".into(),
            status: "Completed".into(),
            error_message: None,
        };
        db.upsert_scheduled_task_run(&first).await.unwrap();
        assert_eq!(
            db.get_scheduled_task_run("RefreshLibrary").await.unwrap(),
            Some(first)
        );

        let failed = ScheduledTaskRunRow {
            task_id: "RefreshLibrary".into(),
            name: "Scan Media Library".into(),
            key: "RefreshLibrary".into(),
            start_time_utc: "2026-12-30T13:00:00Z".into(),
            end_time_utc: "2026-12-30T13:00:05Z".into(),
            status: "Failed".into(),
            error_message: Some("disk full".into()),
        };
        db.upsert_scheduled_task_run(&failed).await.unwrap();
        assert_eq!(
            db.list_scheduled_task_runs().await.unwrap(),
            vec![failed]
        );
        assert_eq!(db.get_scheduled_task_run("Missing").await.unwrap(), None);
    }
}
