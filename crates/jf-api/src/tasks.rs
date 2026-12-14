use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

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
}

#[derive(Clone)]
pub struct TaskManager {
    tasks: Arc<RwLock<HashMap<String, TaskInfoDto>>>,
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskManager {
    pub fn new() -> Self {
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
                    interval_ticks: Some(12 * 3600 * 10_000_000),
                }],
                description: "Scans your media libraries for new, updated, and removed files."
                    .to_string(),
                category: "Library".to_string(),
                is_hidden: false,
                key: "RefreshLibrary".to_string(),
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
                    interval_ticks: Some(24 * 3600 * 10_000_000),
                }],
                description: "Deletes stale HLS transcoding segments from disk.".to_string(),
                category: "Maintenance".to_string(),
                is_hidden: false,
                key: "CleanTranscodeDirectory".to_string(),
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
                    interval_ticks: Some(12 * 3600 * 10_000_000),
                }],
                description: "Asks the segment providers (chapter names and plugins) about every episode and movie again, for Skip Intro and Skip Credits."
                    .to_string(),
                category: "Library".to_string(),
                is_hidden: false,
                key: "TaskExtractMediaSegments".to_string(),
            },
        );
        Self {
            tasks: Arc::new(RwLock::new(map)),
        }
    }

    pub async fn list(&self) -> Vec<TaskInfoDto> {
        let map = self.tasks.read().await;
        let mut list: Vec<TaskInfoDto> = map.values().cloned().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    pub async fn get(&self, id: &str) -> Option<TaskInfoDto> {
        self.tasks.read().await.get(id).cloned()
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

    pub async fn mark_finished(&self, id: &str, started_at: String, err: Option<String>) {
        let mut map = self.tasks.write().await;
        if let Some(t) = map.get_mut(id) {
            t.state = "Idle".to_string();
            t.current_progress_percentage = None;
            t.last_execution_result = Some(TaskResultDto {
                start_time_utc: started_at,
                end_time_utc: Utc::now().to_rfc3339(),
                status: if err.is_some() { "Failed" } else { "Completed" }.to_string(),
                name: t.name.clone(),
                key: t.key.clone(),
                id: t.id.clone(),
                error_message: err,
            });
        }
    }

    /// Makes the active plugins' declared tasks (key `<pluginId>.<taskKey>`, category = the
    /// plugin's name, interval trigger from `defaultIntervalHours`) match the task list: new
    /// ones are added, changed ones updated (keeping their last result), and those of plugins no
    /// longer running removed unless they are running.
    pub async fn sync_plugin_tasks(&self, plugins: &[jf_plugins::ActivePlugin]) {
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
                                interval_ticks: Some(i64::from(h) * 3600 * 10_000_000),
                            })
                            .into_iter()
                            .collect(),
                        description: t.description.clone(),
                        category: plugin.name.clone(),
                        is_hidden: false,
                        key,
                    },
                );
            }
        }
        let mut map = self.tasks.write().await;
        map.retain(|id, t| !is_plugin_task(id) || wanted.contains_key(id) || t.state == "Running");
        for (id, task) in wanted {
            match map.get_mut(&id) {
                Some(existing) => {
                    existing.name = task.name;
                    existing.description = task.description;
                    existing.category = task.category;
                    existing.triggers = task.triggers;
                }
                None => {
                    map.insert(id, task);
                }
            }
        }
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
