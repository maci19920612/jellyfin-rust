use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use jf_db::{Db, ScheduledTaskRunRow};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::warn;

use crate::scheduler::{
    compute_next_run_utc, Clock, SystemClock, DEFAULT_STARTUP_GRACE, TICKS_PER_HOUR,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct TaskResultDto {
    pub start_time_utc: String,
    pub end_time_utc: String,
    pub status: String,
    pub name: String,
    pub key: String,
    pub id: String,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct TaskTriggerDto {
    #[serde(rename = "Type")]
    pub trigger_type: String,
    pub interval_ticks: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_of_day_ticks: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct TaskInfoDto {
    pub name: String,
    pub state: String,
    pub current_progress_percentage: Option<f64>,
    pub id: String,
    pub last_execution_result: Option<TaskResultDto>,
    pub triggers: Vec<TaskTriggerDto>,
    pub description: String,
    pub category: String,
    pub is_hidden: bool,
    pub key: String,
    /// When the scheduler next plans to run this task (RFC 3339 UTC). Omitted while running or
    /// for tasks without triggers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_time_utc: Option<String>,
}

#[derive(Clone)]
pub struct TaskManager {
    tasks: Arc<RwLock<HashMap<String, TaskInfoDto>>>,
    persisted_runs: Arc<RwLock<HashMap<String, TaskResultDto>>>,
    db: Option<Db>,
    clock: Arc<dyn Clock>,
    startup_at: DateTime<Utc>,
    startup_grace: Duration,
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskManager {
    pub fn new() -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let startup_at = clock.now_utc();
        let mut map = HashMap::new();
        map.insert(
            "RefreshLibrary".to_string(),
            TaskInfoDto {
                name: "Scan Media Library".to_string(),
                state: "Idle".to_string(),
                current_progress_percentage: None,
                id: "RefreshLibrary".to_string(),
                last_execution_result: None,
                triggers: vec![TaskTriggerDto {
                    trigger_type: "IntervalTrigger".to_string(),
                    interval_ticks: Some(12 * TICKS_PER_HOUR),
                    time_of_day_ticks: None,
                }],
                description: "Scans your media libraries for new, updated, and removed files. On schedule, a folder that has become empty keeps its items, as it may be a disk that isn't mounted; running the task removes them."
                    .to_string(),
                category: "Library".to_string(),
                is_hidden: false,
                key: "RefreshLibrary".to_string(),
                next_run_time_utc: None,
            },
        );
        map.insert(
            "CleanTranscodeDirectory".to_string(),
            TaskInfoDto {
                name: "Clean Transcode Directory".to_string(),
                state: "Idle".to_string(),
                current_progress_percentage: None,
                id: "CleanTranscodeDirectory".to_string(),
                last_execution_result: None,
                triggers: vec![TaskTriggerDto {
                    trigger_type: "IntervalTrigger".to_string(),
                    interval_ticks: Some(24 * TICKS_PER_HOUR),
                    time_of_day_ticks: None,
                }],
                description:
                    "Deletes orphaned files and directories left in the transcode folder without interrupting active streams."
                        .to_string(),
                category: "Maintenance".to_string(),
                is_hidden: false,
                key: "CleanTranscodeDirectory".to_string(),
                next_run_time_utc: None,
            },
        );
        map.insert(crate::trickplay::TASK_ID.to_string(), crate::trickplay::task_info());
        map.insert(
            "TaskExtractMediaSegments".to_string(),
            TaskInfoDto {
                name: "Media Segment Scan".to_string(),
                state: "Idle".to_string(),
                current_progress_percentage: None,
                id: "TaskExtractMediaSegments".to_string(),
                last_execution_result: None,
                triggers: vec![TaskTriggerDto {
                    trigger_type: "IntervalTrigger".to_string(),
                    interval_ticks: Some(12 * TICKS_PER_HOUR),
                    time_of_day_ticks: None,
                }],
                description: "Asks the segment providers (chapter names and plugins) about every episode and movie again, for Skip Intro and Skip Credits."
                    .to_string(),
                category: "Library".to_string(),
                is_hidden: false,
                key: "TaskExtractMediaSegments".to_string(),
                next_run_time_utc: None,
            },
        );
        Self {
            tasks: Arc::new(RwLock::new(map)),
            persisted_runs: Arc::new(RwLock::new(HashMap::new())),
            db: None,
            clock,
            startup_at,
            startup_grace: DEFAULT_STARTUP_GRACE,
        }
    }

    pub fn with_db(mut self, db: Db) -> Self {
        self.db = Some(db);
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.startup_at = clock.now_utc();
        self.clock = clock;
        self
    }

    pub fn with_startup_grace(mut self, grace: Duration) -> Self {
        self.startup_grace = grace;
        self
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }

    pub fn startup_at(&self) -> DateTime<Utc> {
        self.startup_at
    }

    pub fn startup_grace(&self) -> Duration {
        self.startup_grace
    }

    /// Loads persisted last-run results from SQLite into memory and applies them to tasks.
    /// Runs cached here are also restored whenever a plugin task is discovered later.
    pub async fn load_persisted_runs(&self) {
        let Some(ref db) = self.db else {
            return;
        };
        let rows = match db.list_scheduled_task_runs().await {
            Ok(rows) => rows,
            Err(e) => {
                warn!(error = %e, "could not load persisted scheduled task runs");
                return;
            }
        };
        let mut cache = self.persisted_runs.write().await;
        let mut map = self.tasks.write().await;
        for row in rows {
            let result = TaskResultDto {
                start_time_utc: row.start_time_utc,
                end_time_utc: row.end_time_utc,
                status: row.status,
                name: row.name,
                key: row.key,
                id: row.task_id.clone(),
                error_message: row.error_message,
            };
            if let Some(t) = map.get_mut(&row.task_id) {
                t.last_execution_result = Some(result.clone());
            }
            cache.insert(row.task_id, result);
        }
    }

    fn populate_next_run(&self, task: &mut TaskInfoDto, now: DateTime<Utc>) {
        task.next_run_time_utc =
            compute_next_run_utc(task, self.clock.as_ref(), now, self.startup_at, self.startup_grace)
                .map(|dt| dt.to_rfc3339());
    }

    /// Lists all tasks without computing `next_run_time_utc` (used by the scheduler).
    pub(crate) async fn list_raw(&self) -> Vec<TaskInfoDto> {
        let map = self.tasks.read().await;
        let mut list: Vec<TaskInfoDto> = map.values().cloned().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    pub async fn list(&self) -> Vec<TaskInfoDto> {
        let mut list = self.list_raw().await;
        let now = self.clock.now_utc();
        for t in &mut list {
            self.populate_next_run(t, now);
        }
        list
    }

    pub async fn get(&self, id: &str) -> Option<TaskInfoDto> {
        let mut task = self.tasks.read().await.get(id).cloned()?;
        let now = self.clock.now_utc();
        self.populate_next_run(&mut task, now);
        Some(task)
    }

    pub async fn mark_running(&self, id: &str) -> bool {
        let mut map = self.tasks.write().await;
        if let Some(t) = map.get_mut(id) {
            if t.state == "Running" {
                return false;
            }
            t.state = "Running".to_string();
            t.current_progress_percentage = Some(0.0);
            true
        } else {
            false
        }
    }

    /// Ends a task's running state without recording a run.
    pub async fn mark_idle(&self, id: &str) {
        if let Some(t) = self.tasks.write().await.get_mut(id) {
            t.state = "Idle".to_string();
            t.current_progress_percentage = None;
        }
    }

    pub async fn mark_finished(&self, id: &str, started_at: String, err: Option<String>) {
        let end_time_utc = self.clock.now_utc().to_rfc3339();
        let status = match err.as_deref() {
            None => "Completed",
            Some(msg) if msg.eq_ignore_ascii_case("cancelled") => "Cancelled",
            Some(_) => "Failed",
        }
        .to_string();

        let result = {
            let mut map = self.tasks.write().await;
            let Some(t) = map.get_mut(id) else {
                return;
            };
            t.state = "Idle".to_string();
            t.current_progress_percentage = None;
            let result = TaskResultDto {
                start_time_utc: started_at.clone(),
                end_time_utc,
                status,
                name: t.name.clone(),
                key: t.key.clone(),
                id: t.id.clone(),
                error_message: err,
            };
            t.last_execution_result = Some(result.clone());
            result
        };

        if !started_at.is_empty() {
            self.persisted_runs
                .write()
                .await
                .insert(id.to_string(), result.clone());
            if let Some(ref db) = self.db {
                let row = ScheduledTaskRunRow {
                    task_id: result.id,
                    name: result.name,
                    key: result.key,
                    start_time_utc: result.start_time_utc,
                    end_time_utc: result.end_time_utc,
                    status: result.status,
                    error_message: result.error_message,
                };
                if let Err(e) = db.upsert_scheduled_task_run(&row).await {
                    warn!(task = %id, error = %e, "could not persist scheduled task run");
                }
            }
        }
    }

    /// Makes the active plugins' declared tasks (key `<pluginId>.<taskKey>`, category = the
    /// plugin's name, interval trigger from `defaultIntervalHours`) match the task list: new
    /// ones are added (restoring any persisted last run), changed ones updated (keeping their
    /// last result), and those of plugins no longer running removed unless they are running.
    /// Returns `true` if any task was added, updated, or removed.
    pub async fn sync_plugin_tasks(&self, plugins: &[jf_plugins::ActivePlugin]) -> bool {
        let mut wanted: HashMap<String, TaskInfoDto> = HashMap::new();
        for plugin in plugins {
            for t in &plugin.manifest.tasks {
                let key = format!("{}.{}", plugin.id, t.key);
                wanted.insert(
                    key.clone(),
                    TaskInfoDto {
                        name: t.name.clone(),
                        state: "Idle".to_string(),
                        current_progress_percentage: None,
                        id: key.clone(),
                        last_execution_result: None,
                        triggers: t
                            .default_interval_hours
                            .filter(|h| *h > 0)
                            .map(|h| TaskTriggerDto {
                                trigger_type: "IntervalTrigger".to_string(),
                                interval_ticks: Some(i64::from(h) * TICKS_PER_HOUR),
                                time_of_day_ticks: None,
                            })
                            .into_iter()
                            .collect(),
                        description: t.description.clone(),
                        category: plugin.name.clone(),
                        is_hidden: false,
                        key,
                        next_run_time_utc: None,
                    },
                );
            }
        }
        let persisted = self.persisted_runs.read().await;
        let mut map = self.tasks.write().await;
        let before_len = map.len();
        map.retain(|id, t| !is_plugin_task(id) || wanted.contains_key(id) || t.state == "Running");
        let mut changed = map.len() != before_len;
        for (id, mut task) in wanted {
            match map.get_mut(&id) {
                Some(existing) => {
                    let triggers_changed = existing.triggers.len() != task.triggers.len()
                        || existing.triggers.iter().zip(&task.triggers).any(|(a, b)| {
                            a.trigger_type != b.trigger_type
                                || a.interval_ticks != b.interval_ticks
                                || a.time_of_day_ticks != b.time_of_day_ticks
                        });
                    if existing.name != task.name
                        || existing.description != task.description
                        || existing.category != task.category
                        || triggers_changed
                    {
                        existing.name = task.name;
                        existing.description = task.description;
                        existing.category = task.category;
                        existing.triggers = task.triggers;
                        changed = true;
                    }
                }
                None => {
                    task.last_execution_result = persisted.get(&id).cloned();
                    map.insert(id, task);
                    changed = true;
                }
            }
        }
        changed
    }

    /// The running task's progress, 0–100.
    pub async fn set_progress(&self, id: &str, percent: f64) {
        let mut map = self.tasks.write().await;
        if let Some(t) = map.get_mut(id)
            && t.state == "Running"
        {
            t.current_progress_percentage = Some(percent.clamp(0.0, 100.0));
        }
    }
}

/// Plugin task ids are `<pluginId>.<taskKey>`; the server's own have no dot.
pub fn is_plugin_task(id: &str) -> bool {
    id.contains('.')
}
