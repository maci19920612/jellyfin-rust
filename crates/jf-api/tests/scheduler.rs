//! Deterministic tests for the unified scheduled-task scheduler using `FakeClock` (no real-time
//! sleeps).

mod common;

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use common::TestHarness;
use http::{Method, StatusCode};
use jf_api::scheduler::{
    compute_next_run_utc, is_heavy_task, Clock, FakeClock, TaskRunner, TaskScheduler,
    TICKS_PER_HOUR,
};
use jf_api::segments::extract::spawn_after_scan;
use jf_api::tasks::TaskManager;
use jf_api::trickplay;
use jf_library::ScanKind;
use jf_plugin_sdk::manifest::Manifest;
use jf_plugins::ActivePlugin;
use tokio::sync::Notify;

fn utc(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, min, s).unwrap()
}

struct FakeRunnerState {
    started: Vec<(String, DateTime<Utc>)>,
    headroom: bool,
    plugins: Vec<ActivePlugin>,
    next_error: Option<String>,
    auto_finish: bool,
}

#[derive(Clone)]
struct FakeRunner {
    tasks: TaskManager,
    clock: FakeClock,
    notify: Arc<Notify>,
    state: Arc<Mutex<FakeRunnerState>>,
}

impl FakeRunner {
    fn new(tasks: TaskManager, clock: FakeClock, notify: Arc<Notify>) -> Self {
        Self {
            tasks,
            clock,
            notify,
            state: Arc::new(Mutex::new(FakeRunnerState {
                started: Vec::new(),
                headroom: true,
                plugins: Vec::new(),
                next_error: None,
                auto_finish: true,
            })),
        }
    }

    fn started_ids(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .started
            .iter()
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn clear_started(&self) {
        self.state.lock().unwrap().started.clear();
    }

    fn set_headroom(&self, ok: bool) {
        self.state.lock().unwrap().headroom = ok;
    }

    fn set_plugins(&self, plugins: Vec<ActivePlugin>) {
        self.state.lock().unwrap().plugins = plugins;
    }

    fn set_next_error(&self, err: Option<String>) {
        self.state.lock().unwrap().next_error = err;
    }

    fn set_auto_finish(&self, auto: bool) {
        self.state.lock().unwrap().auto_finish = auto;
    }

    async fn finish(&self, task_id: &str, started_at: DateTime<Utc>, err: Option<String>) {
        self.tasks
            .mark_finished(task_id, started_at.to_rfc3339(), err)
            .await;
        self.notify.notify_one();
    }
}

impl TaskRunner for FakeRunner {
    fn sync_plugin_tasks(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let plugins = self.state.lock().unwrap().plugins.clone();
            self.tasks.sync_plugin_tasks(&plugins).await;
        })
    }

    fn has_transcode_headroom(&self) -> bool {
        self.state.lock().unwrap().headroom
    }

    fn spawn_task(
        &self,
        task_id: String,
        started_at: DateTime<Utc>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async move {
            if !self.tasks.mark_running(&task_id).await {
                return false;
            }
            let (auto_finish, err) = {
                let mut st = self.state.lock().unwrap();
                st.started.push((task_id.clone(), started_at));
                (st.auto_finish, st.next_error.take())
            };
            if auto_finish {
                let end_err = err;
                let _ = self.clock.now_utc();
                self.finish(&task_id, started_at, end_err).await;
            }
            true
        })
    }
}

fn make_plugin_with_task(id: &str, name: &str, task_key: &str, hours: u32) -> ActivePlugin {
    let manifest_json = serde_json::json!({
        "id": id,
        "name": name,
        "version": "1.0.0",
        "description": "Test plugin",
        "author": "Test",
        "entry": "test-plugin",
        "tasks": [{
            "key": task_key,
            "name": "Plugin Sync",
            "description": "Runs plugin sync.",
            "defaultIntervalHours": hours
        }]
    });
    let manifest: Manifest = serde_json::from_value(manifest_json).unwrap();
    ActivePlugin {
        id: id.into(),
        name: name.into(),
        provider_name: name.into(),
        capabilities: vec![],
        manifest: Arc::new(manifest),
    }
}

fn setup_scheduler(
    db: Option<jf_db::Db>,
    start: DateTime<Utc>,
    offset: FixedOffset,
    grace: Duration,
) -> (FakeClock, TaskManager, FakeRunner, TaskScheduler) {
    let clock = FakeClock::new(start, offset);
    let mut tasks = TaskManager::new()
        .with_clock(Arc::new(clock.clone()))
        .with_startup_grace(grace);
    if let Some(db) = db {
        tasks = tasks.with_db(db);
    }
    let notify = Arc::new(Notify::new());
    let runner = FakeRunner::new(tasks.clone(), clock.clone(), notify.clone());
    let scheduler = TaskScheduler::new(
        tasks.clone(),
        Arc::new(clock.clone()),
        Arc::new(runner.clone()),
        notify,
    )
    .with_startup_at(start)
    .with_startup_grace(grace);
    (clock, tasks, runner, scheduler)
}

#[tokio::test]
async fn interval_trigger_fires_at_interval_after_grace() {
    let start = utc(2026, 12, 30, 10, 0, 0);
    let (clock, tasks, runner, scheduler) = setup_scheduler(
        None,
        start,
        FixedOffset::east_opt(0).unwrap(),
        Duration::from_secs(60),
    );
    // Mark daily trickplay and other tasks as recently run so only CleanTranscodeDirectory fires.
    tasks
        .mark_finished("RefreshLibrary", start.to_rfc3339(), None)
        .await;
    tasks
        .mark_finished("TaskExtractMediaSegments", start.to_rfc3339(), None)
        .await;

    // At t=0, CleanTranscodeDirectory is overdue but waits for startup grace.
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());
    assert_eq!(out.next_wakeup, start + chrono::Duration::seconds(60));

    // At t=59s, still waiting.
    clock.advance(Duration::from_secs(59));
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());

    // At t=60s, CleanTranscodeDirectory fires!
    clock.advance(Duration::from_secs(1));
    let out = scheduler.tick().await;
    assert_eq!(out.started, vec!["CleanTranscodeDirectory"]);

    // Advance to 11h59m59s after start (1s before RefreshLibrary's 12h trigger).
    clock.set(start + chrono::Duration::seconds(12 * 3600 - 1));
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());

    // Advance 1s to exactly 12h after RefreshLibrary's last run: RefreshLibrary fires.
    clock.advance(Duration::from_secs(1));
    let out = scheduler.tick().await;
    assert!(out.started.contains(&"RefreshLibrary".to_string()));
    assert!(out.started.contains(&"TaskExtractMediaSegments".to_string()) || out.deferred_for_heavy.contains(&"TaskExtractMediaSegments".to_string()));
    assert_eq!(runner.started_ids().len(), 2);
}

#[tokio::test]
async fn daily_trigger_fires_at_three_local_and_rolls_over() {
    // UTC+02:00, starting at 02:30 local (00:30 UTC).
    let offset = FixedOffset::east_opt(2 * 3600).unwrap();
    let start = utc(2026, 12, 30, 0, 30, 0);
    let (clock, tasks, runner, scheduler) =
        setup_scheduler(None, start, offset, Duration::from_secs(30));

    // Mark interval tasks as fresh so only RefreshTrickplayImages is under test.
    for id in ["RefreshLibrary", "TaskExtractMediaSegments", "CleanTranscodeDirectory"] {
        tasks.mark_finished(id, start.to_rfc3339(), None).await;
    }

    let info = tasks.get(trickplay::TASK_ID).await.unwrap();
    assert_eq!(
        info.next_run_time_utc.as_deref(),
        Some(utc(2026, 12, 30, 1, 0, 0).to_rfc3339().as_str())
    );
    assert_eq!(
        info.triggers[0].time_of_day_ticks,
        Some(3 * TICKS_PER_HOUR)
    );

    // At 02:59:59 local, still not due.
    clock.set(utc(2026, 12, 30, 0, 59, 59));
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());

    // At 03:00:00 local (01:00 UTC), fires!
    clock.set(utc(2026, 12, 30, 1, 0, 0));
    let out = scheduler.tick().await;
    assert_eq!(out.started, vec![trickplay::TASK_ID]);

    // Next run rolls over to tomorrow 03:00 local (2026-12-31 01:00 UTC).
    let info = tasks.get(trickplay::TASK_ID).await.unwrap();
    assert_eq!(
        info.next_run_time_utc.as_deref(),
        Some(utc(2026, 12, 31, 1, 0, 0).to_rfc3339().as_str())
    );

    // Advance to 02:59:59 local tomorrow -> trickplay does not run yet.
    runner.clear_started();
    for id in ["RefreshLibrary", "TaskExtractMediaSegments", "CleanTranscodeDirectory"] {
        tasks
            .mark_finished(id, utc(2026, 12, 31, 0, 50, 0).to_rfc3339(), None)
            .await;
    }
    clock.set(utc(2026, 12, 31, 0, 59, 59));
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());

    // At 03:00:00 local tomorrow -> fires again!
    clock.set(utc(2026, 12, 31, 1, 0, 0));
    let out = scheduler.tick().await;
    assert_eq!(out.started, vec![trickplay::TASK_ID]);
}

#[tokio::test]
async fn last_run_persists_across_restart() {
    let dir = std::env::temp_dir().join(format!(
        "jf_sched_restart_{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("jellyfin.db");
    let offset = FixedOffset::east_opt(0).unwrap();

    // First server lifetime: run tasks and record timestamps.
    {
        let db = jf_db::connect(&db_path).await.unwrap();
        let t0 = utc(2026, 12, 30, 8, 0, 0);
        let (_, tasks, _, _) =
            setup_scheduler(Some(db), t0, offset, Duration::from_secs(60));
        tasks
            .mark_finished("RefreshLibrary", t0.to_rfc3339(), None)
            .await;
        tasks
            .mark_finished(
                "TaskExtractMediaSegments",
                t0.to_rfc3339(),
                None,
            )
            .await;
        // CleanTranscodeDirectory ran 25h before restart time (overdue).
        tasks
            .mark_finished(
                "CleanTranscodeDirectory",
                utc(2026, 12, 29, 7, 0, 0).to_rfc3339(),
                None,
            )
            .await;
        // Trickplay ran yesterday at 03:00, so today's 03:00 slot was missed.
        tasks
            .mark_finished(
                trickplay::TASK_ID,
                utc(2026, 12, 29, 3, 0, 0).to_rfc3339(),
                None,
            )
            .await;
    }

    // Second server lifetime: reopen the same SQLite DB at 09:00 (1h after RefreshLibrary).
    let db = jf_db::connect(&db_path).await.unwrap();
    let restart = utc(2026, 12, 30, 9, 0, 0);
    let (clock, tasks, runner, scheduler) =
        setup_scheduler(Some(db), restart, offset, Duration::from_secs(60));
    tasks.load_persisted_runs().await;

    // RefreshLibrary is NOT due at restart and its next run is NOT postponed to 21:00.
    let scan = tasks.get("RefreshLibrary").await.unwrap();
    assert_eq!(
        scan.last_execution_result.as_ref().unwrap().status,
        "Completed"
    );
    assert_eq!(
        scan.next_run_time_utc.as_deref(),
        Some(utc(2026, 12, 30, 20, 0, 0).to_rfc3339().as_str())
    );

    // Overdue tasks wait for the 60s startup grace delay.
    let out = scheduler.tick().await;
    assert!(out.started.is_empty(), "must wait for startup grace");

    clock.advance(Duration::from_secs(60));
    let out = scheduler.tick().await;
    assert!(out.started.contains(&"CleanTranscodeDirectory".to_string()));
    assert!(out.started.contains(&trickplay::TASK_ID.to_string()));
    assert!(!runner.started_ids().contains(&"RefreshLibrary".to_string()));
    assert!(
        !runner
            .started_ids()
            .contains(&"TaskExtractMediaSegments".to_string())
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn overdue_task_waits_for_startup_grace_delay() {
    let start = utc(2026, 12, 30, 12, 0, 0);
    let (clock, tasks, _, scheduler) = setup_scheduler(
        None,
        start,
        FixedOffset::east_opt(0).unwrap(),
        Duration::from_secs(45),
    );
    for id in ["RefreshLibrary", "TaskExtractMediaSegments"] {
        tasks.mark_finished(id, start.to_rfc3339(), None).await;
    }

    let out = scheduler.tick().await;
    assert!(out.started.is_empty());
    assert_eq!(out.next_wakeup, start + chrono::Duration::seconds(45));

    clock.advance(Duration::from_secs(44));
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());

    clock.advance(Duration::from_secs(1));
    let out = scheduler.tick().await;
    assert_eq!(out.started, vec!["CleanTranscodeDirectory"]);
}

#[tokio::test]
async fn manual_and_scheduled_runs_never_overlap() {
    let start = utc(2026, 12, 30, 12, 0, 0);
    let (clock, tasks, runner, scheduler) = setup_scheduler(
        None,
        start,
        FixedOffset::east_opt(0).unwrap(),
        Duration::from_secs(0),
    );
    for id in ["TaskExtractMediaSegments", "CleanTranscodeDirectory"] {
        tasks.mark_finished(id, start.to_rfc3339(), None).await;
    }

    // Simulate a manual start holding the RefreshLibrary lock.
    assert!(tasks.mark_running("RefreshLibrary").await);
    assert!(!tasks.mark_running("RefreshLibrary").await);

    // Even though RefreshLibrary is overdue, the scheduler must not start a second run.
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());
    assert!(runner.started_ids().is_empty());

    // Manual run finishes at `start + 2m`.
    clock.advance(Duration::from_secs(120));
    tasks
        .mark_finished("RefreshLibrary", clock.now_utc().to_rfc3339(), None)
        .await;

    // Next tick sees the fresh manual run and does not re-run immediately.
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());
}

#[tokio::test]
async fn failing_and_cancelled_tasks_record_status_and_reschedule() {
    let db = jf_db::connect_in_memory().await.unwrap();
    let start = utc(2026, 12, 30, 12, 0, 0);
    let (clock, tasks, runner, scheduler) = setup_scheduler(
        Some(db.clone()),
        start,
        FixedOffset::east_opt(0).unwrap(),
        Duration::from_secs(0),
    );
    for id in ["RefreshLibrary", "TaskExtractMediaSegments"] {
        tasks.mark_finished(id, start.to_rfc3339(), None).await;
    }

    runner.set_next_error(Some("disk full".into()));
    let out = scheduler.tick().await;
    assert_eq!(out.started, vec!["CleanTranscodeDirectory"]);

    let t = tasks.get("CleanTranscodeDirectory").await.unwrap();
    let last = t.last_execution_result.unwrap();
    assert_eq!(last.status, "Failed");
    assert_eq!(last.error_message.as_deref(), Some("disk full"));

    let persisted = db
        .get_scheduled_task_run("CleanTranscodeDirectory")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted.status, "Failed");
    assert_eq!(persisted.error_message.as_deref(), Some("disk full"));

    // Must not retry immediately; waits until the next 24h interval.
    clock.advance(Duration::from_secs(60));
    assert!(scheduler.tick().await.started.is_empty());

    clock.advance(Duration::from_secs(24 * 3600 - 60));
    for id in ["RefreshLibrary", "TaskExtractMediaSegments", trickplay::TASK_ID] {
        tasks.mark_finished(id, clock.now_utc().to_rfc3339(), None).await;
    }
    runner.set_next_error(Some("Cancelled".into()));
    let out = scheduler.tick().await;
    assert_eq!(out.started, vec!["CleanTranscodeDirectory"]);

    let cancelled = tasks.get("CleanTranscodeDirectory").await.unwrap();
    assert_eq!(cancelled.last_execution_result.unwrap().status, "Cancelled");
}

#[tokio::test]
async fn dynamic_plugin_enable_disable_and_reenable_keeps_persisted_run() {
    let db = jf_db::connect_in_memory().await.unwrap();
    let start = utc(2026, 12, 30, 12, 0, 0);
    let (clock, tasks, runner, scheduler) = setup_scheduler(
        Some(db),
        start,
        FixedOffset::east_opt(0).unwrap(),
        Duration::from_secs(60),
    );
    for id in ["RefreshLibrary", "TaskExtractMediaSegments", "CleanTranscodeDirectory"] {
        tasks.mark_finished(id, start.to_rfc3339(), None).await;
    }

    let plugin = make_plugin_with_task("plug-1", "Example Plugin", "Sync", 6);
    let task_id = "plug-1.Sync";

    // Enable plugin dynamically.
    runner.set_plugins(vec![plugin.clone()]);
    let out = scheduler.tick().await;
    assert!(out.started.is_empty(), "new plugin task waits for startup grace");
    assert!(tasks.get(task_id).await.is_some());

    clock.advance(Duration::from_secs(60));
    let out = scheduler.tick().await;
    assert_eq!(out.started, vec![task_id]);

    // Disable/remove plugin dynamically.
    runner.set_plugins(vec![]);
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());
    assert!(tasks.get(task_id).await.is_none());

    // Re-enable plugin 1 hour later: persisted last run is restored, so no immediate re-run.
    clock.advance(Duration::from_secs(3600));
    runner.set_plugins(vec![plugin]);
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());
    let restored = tasks.get(task_id).await.unwrap();
    assert_eq!(
        restored.last_execution_result.as_ref().unwrap().status,
        "Completed"
    );

    // Advance the remaining 5 hours -> fires on its original 6h cadence.
    clock.advance(Duration::from_secs(5 * 3600));
    let out = scheduler.tick().await;
    assert_eq!(out.started, vec![task_id]);
}

#[tokio::test]
async fn heavy_tasks_serialize_and_defer_when_transcodes_are_busy() {
    let start = utc(2026, 12, 30, 4, 0, 0);
    let (_, tasks, runner, scheduler) = setup_scheduler(
        None,
        start,
        FixedOffset::east_opt(0).unwrap(),
        Duration::from_secs(0),
    );
    runner.set_auto_finish(false);

    // Make trickplay overdue too (missed 03:00 today).
    tasks
        .mark_finished(
            trickplay::TASK_ID,
            utc(2026, 12, 29, 3, 0, 0).to_rfc3339(),
            None,
        )
        .await;

    // When transcoding headroom is unavailable, all 3 heavy tasks defer while CleanTranscodeDirectory runs.
    runner.set_headroom(false);
    let out = scheduler.tick().await;
    assert_eq!(out.started, vec!["CleanTranscodeDirectory"]);
    assert_eq!(out.deferred_for_headroom.len(), 3);
    for id in &out.deferred_for_headroom {
        assert!(is_heavy_task(id));
    }
    runner.finish("CleanTranscodeDirectory", start, None).await;

    // Restore headroom: only ONE heavy task runs at a time.
    runner.set_headroom(true);
    let out = scheduler.tick().await;
    assert_eq!(out.started.len(), 1);
    assert!(is_heavy_task(&out.started[0]));
    assert_eq!(out.deferred_for_heavy.len(), 2);
    let first = out.started[0].clone();

    // Another tick while the first heavy task is running starts nothing.
    let out = scheduler.tick().await;
    assert!(out.started.is_empty());
    assert_eq!(out.deferred_for_heavy.len(), 2);

    // Finish first -> second starts, third waits.
    runner.finish(&first, start, None).await;
    let out = scheduler.tick().await;
    assert_eq!(out.started.len(), 1);
    assert_eq!(out.deferred_for_heavy.len(), 1);
    let second = out.started[0].clone();

    // Finish second -> third starts.
    runner.finish(&second, start, None).await;
    let out = scheduler.tick().await;
    assert_eq!(out.started.len(), 1);
    assert!(out.deferred_for_heavy.is_empty());
    let third = out.started[0].clone();
    runner.finish(&third, start, None).await;

    assert_ne!(first, second);
    assert_ne!(second, third);
    assert_ne!(first, third);
}

#[tokio::test]
async fn spawn_loop_wakes_deterministically_on_fake_clock_advance() {
    let start = utc(2026, 12, 30, 12, 0, 0);
    let (clock, tasks, runner, scheduler) = setup_scheduler(
        None,
        start,
        FixedOffset::east_opt(0).unwrap(),
        Duration::from_secs(60),
    );
    for id in ["RefreshLibrary", "TaskExtractMediaSegments"] {
        tasks.mark_finished(id, start.to_rfc3339(), None).await;
    }

    let handle = scheduler.spawn();
    // Let the background loop run its initial tick (yield only, no wall-clock sleep).
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(runner.started_ids().is_empty());

    clock.advance(Duration::from_secs(60));
    for _ in 0..50 {
        if runner.started_ids().contains(&"CleanTranscodeDirectory".to_string()) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(runner.started_ids(), vec!["CleanTranscodeDirectory"]);
    handle.abort();
}

#[tokio::test]
async fn compute_next_run_handles_never_run_daily_and_manual_only_tasks() {
    let clock = FakeClock::utc(utc(2026, 12, 30, 14, 0, 0));
    let mut manual = trickplay::task_info();
    manual.triggers.clear();
    assert_eq!(
        compute_next_run_utc(&manual, &clock, clock.now_utc(), clock.now_utc(), Duration::from_secs(60)),
        None
    );

    let mut running = trickplay::task_info();
    running.state = "Running".into();
    assert_eq!(
        compute_next_run_utc(&running, &clock, clock.now_utc(), clock.now_utc(), Duration::from_secs(60)),
        None
    );
}

#[tokio::test]
async fn api_exposes_next_run_time_and_daily_time_of_day_ticks() {
    let start = utc(2026, 12, 30, 1, 0, 0);
    let clock = Arc::new(FakeClock::utc(start));
    let mut h = TestHarness::new("scheduler_api").await;
    h.state = h.state.clone().with_task_clock(clock).with_startup_grace(Duration::from_secs(60));
    h.app = jf_api::build_router(h.state.clone());

    let (token, _) = h.complete_setup_and_login().await;
    let (st, list) = h.json_req(Method::GET, "/ScheduledTasks", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    let arr = list.as_array().unwrap();

    for key in [
        "RefreshLibrary",
        "TaskExtractMediaSegments",
        "CleanTranscodeDirectory",
        trickplay::TASK_ID,
    ] {
        let task = arr
            .iter()
            .find(|t| t["Key"] == key)
            .unwrap_or_else(|| panic!("missing task {key}"));
        assert!(
            task["NextRunTimeUtc"].as_str().is_some(),
            "task {key} missing NextRunTimeUtc: {task}"
        );
    }

    let (st, tp) = h
        .json_req(
            Method::GET,
            &format!("/ScheduledTasks/{}", trickplay::TASK_ID),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tp["Triggers"][0]["Type"], "DailyTrigger");
    assert_eq!(tp["Triggers"][0]["TimeOfDayTicks"], 3 * TICKS_PER_HOUR);
    assert_eq!(
        tp["NextRunTimeUtc"].as_str(),
        Some(utc(2026, 12, 30, 3, 0, 0).to_rfc3339().as_str())
    );
}

#[tokio::test]
async fn panicking_task_is_marked_failed_and_releases_heavy_slot() {
    let start = utc(2026, 12, 30, 4, 0, 0);
    let clock = Arc::new(FakeClock::utc(start));
    let mut h = TestHarness::new("scheduler_panic").await;
    h.state = h
        .state
        .clone()
        .with_task_clock(clock.clone())
        .with_startup_grace(Duration::ZERO);

    // Mark RefreshLibrary running and simulate a panic inside run_task_guarded.
    assert!(h.state.tasks.mark_running("RefreshLibrary").await);
    h.state
        .run_task_guarded("RefreshLibrary", start.to_rfc3339(), async move {
            panic!("simulated boom");
        })
        .await;

    let refresh = h.state.tasks.get("RefreshLibrary").await.unwrap();
    assert_eq!(refresh.state, "Idle", "panic must not leave task stuck Running");
    let res = refresh.last_execution_result.unwrap();
    assert_eq!(res.status, "Failed");
    assert!(
        res.error_message
            .as_deref()
            .is_some_and(|m| m.contains("Task panicked")),
        "unexpected error_message: {:?}",
        res.error_message
    );
    assert_eq!(
        refresh.next_run_time_utc.as_deref(),
        Some((start + chrono::Duration::hours(12)).to_rfc3339().as_str())
    );

    // Persisted in SQLite too.
    let persisted = h
        .state
        .db
        .get_scheduled_task_run("RefreshLibrary")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted.status, "Failed");

    // Heavy slot is free so another heavy task can run immediately without re-running RefreshLibrary.
    let notify = Arc::new(Notify::new());
    let runner = FakeRunner::new(h.state.tasks.clone(), (*clock).clone(), notify.clone());
    runner.set_auto_finish(false);
    let scheduler = TaskScheduler::new(
        h.state.tasks.clone(),
        clock.clone(),
        Arc::new(runner),
        notify,
    )
    .with_startup_at(start)
    .with_startup_grace(Duration::ZERO);

    let out = scheduler.tick().await;
    assert!(
        out.started.iter().any(|id| is_heavy_task(id)),
        "expected another heavy task to start after panic released slot: {out:?}"
    );
    assert!(
        !out.started.contains(&"RefreshLibrary".to_string()),
        "panicked task must wait for its next interval instead of retrying immediately"
    );
}

/// A server on a fake clock, with no startup grace.
async fn harness_at(name: &str, start: DateTime<Utc>) -> (TestHarness, FakeClock) {
    let clock = FakeClock::utc(start);
    let mut h = TestHarness::new(name).await;
    h.state = h
        .state
        .clone()
        .with_task_clock(Arc::new(clock.clone()))
        .with_startup_grace(Duration::ZERO);
    h.app = jf_api::build_router(h.state.clone());
    (h, clock)
}

/// Lets spawned work run until `task_id` is no longer running.
async fn wait_until_idle(h: &TestHarness, task_id: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while h.state.tasks.get(task_id).await.unwrap().state == "Running" {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the task finishes");
}

#[tokio::test]
async fn scheduled_scan_holds_the_scan_flag_and_tells_clients() {
    let start = utc(2026, 12, 30, 4, 0, 0);
    let (h, _clock) = harness_at("scheduled_scan", start).await;
    let mut events = h.state.ws_hub.subscribe();

    assert!(h.state.start_scheduled_task("RefreshLibrary", ScanKind::Manual).await);
    assert!(h.state.library_scan_running());
    assert!(!h.state.trigger_library_scan(), "no second scan beside the scheduled one");

    wait_until_idle(&h, "RefreshLibrary").await;
    assert!(!h.state.library_scan_running(), "the flag is free again");
    let result = h.state.tasks.get("RefreshLibrary").await.unwrap().last_execution_result;
    assert_eq!(result.unwrap().status, "Completed");
    let mut changed = false;
    while let Ok(event) = events.try_recv() {
        changed |= format!("{event:?}").contains("LibraryChanged");
    }
    assert!(changed, "clients hear of the scheduled scan");
}

#[tokio::test]
async fn scheduled_scan_waits_while_another_scan_runs() {
    let start = utc(2026, 12, 30, 4, 0, 0);
    let (h, clock) = harness_at("scan_busy", start).await;
    let scheduler = h.state.task_scheduler();

    let other = h.state.try_begin_scan().expect("no scan yet");
    let out = scheduler.tick().await;
    assert!(!out.started.contains(&"RefreshLibrary".to_string()), "{out:?}");
    let task = h.state.tasks.get("RefreshLibrary").await.unwrap();
    assert_eq!(task.state, "Idle");
    assert!(task.last_execution_result.is_none(), "nothing ran");

    drop(other);
    clock.advance(Duration::from_secs(60));
    // Another heavy task may still be running from the first tick.
    for id in ["TaskExtractMediaSegments", trickplay::TASK_ID] {
        wait_until_idle(&h, id).await;
    }
    let out = scheduler.tick().await;
    assert!(out.started.contains(&"RefreshLibrary".to_string()), "{out:?}");
    wait_until_idle(&h, "RefreshLibrary").await;
}

#[tokio::test]
async fn a_panicking_scan_frees_the_scan_flag() {
    let h = TestHarness::new("scan_panic").await;
    let guard = h.state.try_begin_scan().expect("no scan yet");
    assert!(h.state.try_begin_scan().is_none(), "one scan at a time");
    let scan = tokio::spawn(async move {
        let _guard = guard;
        panic!("simulated boom");
    });
    assert!(scan.await.is_err());
    assert!(!h.state.library_scan_running());
}

#[tokio::test]
async fn segment_step_after_a_scan_does_not_move_the_full_run() {
    const SEGMENTS: &str = "TaskExtractMediaSegments";
    let start = utc(2026, 12, 30, 4, 0, 0);
    let (h, clock) = harness_at("after_scan_schedule", start).await;

    // Before any full run, the step leaves the task due as never run.
    spawn_after_scan(&h.state).await.unwrap();
    let task = h.state.tasks.get(SEGMENTS).await.unwrap();
    assert_eq!(task.state, "Idle");
    assert!(task.last_execution_result.is_none());
    assert_eq!(task.next_run_time_utc.as_deref(), Some(start.to_rfc3339().as_str()));

    assert!(h.state.start_scheduled_task(SEGMENTS, ScanKind::Manual).await);
    wait_until_idle(&h, SEGMENTS).await;
    clock.advance(Duration::from_secs(11 * 3600));
    spawn_after_scan(&h.state).await.unwrap();

    let task = h.state.tasks.get(SEGMENTS).await.unwrap();
    assert_eq!(task.last_execution_result.unwrap().start_time_utc, start.to_rfc3339());
    assert_eq!(
        task.next_run_time_utc.as_deref(),
        Some((start + chrono::Duration::hours(12)).to_rfc3339().as_str())
    );
    let stored = h.state.db.get_scheduled_task_run(SEGMENTS).await.unwrap().unwrap();
    assert_eq!(stored.start_time_utc, start.to_rfc3339());
}

#[tokio::test]
async fn a_last_start_in_the_future_is_ignored() {
    let start = utc(2026, 12, 30, 10, 0, 0);
    let (clock, tasks, runner, scheduler) = setup_scheduler(
        None,
        start,
        FixedOffset::east_opt(0).unwrap(),
        Duration::from_secs(60),
    );
    // Stored while the clock was a month ahead.
    let ahead = utc(2027, 1, 30, 10, 0, 0).to_rfc3339();
    for id in ["RefreshLibrary", trickplay::TASK_ID] {
        tasks.mark_finished(id, ahead.clone(), None).await;
    }

    // As never run: the interval task after the grace delay, the daily one at its next slot.
    let next = |id: &'static str| {
        let tasks = tasks.clone();
        async move { tasks.get(id).await.unwrap().next_run_time_utc.unwrap() }
    };
    assert_eq!(next("RefreshLibrary").await, (start + chrono::Duration::seconds(60)).to_rfc3339());
    assert_eq!(next(trickplay::TASK_ID).await, utc(2026, 12, 31, 3, 0, 0).to_rfc3339());

    clock.advance(Duration::from_secs(60));
    scheduler.tick().await;
    assert!(runner.started_ids().contains(&"RefreshLibrary".to_string()));
}

#[tokio::test]
async fn a_startup_time_in_the_future_is_ignored() {
    let now = utc(2026, 12, 30, 10, 0, 0);
    let clock = FakeClock::utc(now);
    let startup = utc(2027, 1, 30, 10, 0, 0);
    let grace = Duration::from_secs(60);
    let next = |task: &jf_api::tasks::TaskInfoDto| {
        compute_next_run_utc(task, &clock, now, startup, grace).unwrap()
    };

    // Never run: both are due, not put off until after the startup time.
    let tasks = TaskManager::new().with_clock(Arc::new(clock.clone()));
    let interval = tasks.get("RefreshLibrary").await.unwrap();
    assert_eq!(next(&interval), now);
    let daily = trickplay::task_info();
    assert_eq!(next(&daily), utc(2026, 12, 30, 3, 0, 0));

    // Run an hour ago: the interval counts from that run.
    let last = now - chrono::Duration::hours(1);
    tasks.mark_finished("RefreshLibrary", last.to_rfc3339(), None).await;
    let interval = tasks.get("RefreshLibrary").await.unwrap();
    assert_eq!(next(&interval), last + chrono::Duration::hours(12));
}

/// The scheduler's own run keeps what an emptied folder held; "Run" removes it.
#[tokio::test]
async fn only_a_scan_a_person_starts_removes_an_emptied_folders_items() {
    let media = std::env::temp_dir().join(format!("jf_scan_kind_{}", std::process::id()));
    let movies = media.join("movies");
    for name in ["One (2024)", "disk/Two (2024)"] {
        let folder = movies.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.file_name().unwrap().to_str().unwrap().to_string() + ".mp4";
        std::fs::write(folder.join(file), b"dummy").unwrap();
    }
    let start = utc(2026, 12, 30, 4, 0, 0);
    let clock = FakeClock::utc(start);
    let mut h = TestHarness::new_with_media("scan_kind", media.clone()).await;
    h.state = h
        .state
        .clone()
        .with_task_clock(Arc::new(clock.clone()))
        .with_startup_grace(Duration::ZERO);
    h.app = jf_api::build_router(h.state.clone());
    let (token, _) = h.complete_setup_and_login().await;
    let paths = [movies.to_string_lossy().to_string()];
    let lib = h.state.db.create_library("Movies", "movies", &paths).await.unwrap();
    jf_library::scan_library(&h.state.db, &lib, &media, ScanKind::Manual)
        .await
        .unwrap();
    let count = || async { h.state.db.count_segment_items().await.unwrap() };
    assert_eq!(count().await, 2);

    // The disk mounted at "disk" is gone, and its mount point is left.
    std::fs::remove_dir_all(movies.join("disk")).unwrap();
    std::fs::create_dir(movies.join("disk")).unwrap();

    let out = h.state.task_scheduler().tick().await;
    assert!(out.started.contains(&"RefreshLibrary".to_string()), "{out:?}");
    wait_until_idle(&h, "RefreshLibrary").await;
    assert_eq!(count().await, 2, "the scheduled scan keeps them");

    let uri = "/ScheduledTasks/Running/RefreshLibrary";
    let (st, _) = h.json_req(Method::POST, uri, Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    wait_until_idle(&h, "RefreshLibrary").await;
    assert_eq!(count().await, 1, "a scan started by hand removes them");
    let _ = std::fs::remove_dir_all(&media);
}
