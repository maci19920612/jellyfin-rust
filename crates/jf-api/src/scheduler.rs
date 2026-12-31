//! Unified background scheduler for built-in and plugin scheduled tasks.
//!
//! Replaces the trickplay-only daily loop with a single scheduler driven by a [`Clock`]
//! abstraction so production uses real wall-clock time and tests run deterministically
//! without sleeping.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Local, NaiveDate, TimeZone, Utc};
use tokio::sync::{oneshot, Notify};
use tracing::{debug, trace};

use crate::tasks::{TaskInfoDto, TaskManager, TaskTriggerDto};

/// Ticks per second used by upstream Jellyfin (`TimeSpan.TicksPerSecond`).
pub const TICKS_PER_SECOND: i64 = 10_000_000;
/// Ticks per hour (`TimeSpan.TicksPerHour`).
pub const TICKS_PER_HOUR: i64 = 3600 * TICKS_PER_SECOND;
/// Default startup grace delay before overdue tasks run automatically.
pub const DEFAULT_STARTUP_GRACE: Duration = Duration::from_secs(60);
/// How soon to re-check a heavy task deferred because transcode slots are busy.
pub const DEFAULT_HEADROOM_RECHECK: Duration = Duration::from_secs(30);
/// Maximum sleep between scheduler ticks, so plugin changes and clock jumps are noticed.
pub const DEFAULT_PLUGIN_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// Clock abstraction for scheduling and deterministic tests.
pub trait Clock: Send + Sync {
    /// Current UTC time.
    fn now_utc(&self) -> DateTime<Utc>;

    /// Most recent local-time occurrence of `hour:00:00` that is `<= now` (converted to UTC).
    fn prev_or_eq_daily_utc(&self, now: DateTime<Utc>, hour: u32) -> DateTime<Utc>;

    /// Next local-time occurrence of `hour:00:00` that is strictly `> now` (converted to UTC).
    fn next_daily_utc(&self, now: DateTime<Utc>, hour: u32) -> DateTime<Utc>;

    /// Sleeps until this clock reaches `deadline`.
    fn sleep_until<'a>(
        &'a self,
        deadline: DateTime<Utc>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

/// Production clock backed by `chrono::Utc` / `chrono::Local` and `tokio::time::sleep`.
#[derive(Debug, Default)]
pub struct SystemClock;

fn resolve_local_day_hour(date: NaiveDate, hour: u32) -> DateTime<Utc> {
    let naive = date.and_hms_opt(hour.min(23), 0, 0).expect("valid hour");
    match Local.from_local_datetime(&naive) {
        chrono::LocalResult::Single(dt) => dt.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(early, _late) => early.with_timezone(&Utc),
        chrono::LocalResult::None => {
            // Spring-forward gap: advance past the skipped hour.
            let later = naive + chrono::Duration::hours(1);
            Local
                .from_local_datetime(&later)
                .earliest()
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or_else(|| Utc.from_utc_datetime(&later))
        }
    }
}

impl Clock for SystemClock {
    fn now_utc(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn prev_or_eq_daily_utc(&self, now: DateTime<Utc>, hour: u32) -> DateTime<Utc> {
        let local_date = now.with_timezone(&Local).date_naive();
        let today = resolve_local_day_hour(local_date, hour);
        if today <= now {
            today
        } else {
            let yesterday = local_date.pred_opt().unwrap_or(local_date);
            resolve_local_day_hour(yesterday, hour)
        }
    }

    fn next_daily_utc(&self, now: DateTime<Utc>, hour: u32) -> DateTime<Utc> {
        let local_date = now.with_timezone(&Local).date_naive();
        let today = resolve_local_day_hour(local_date, hour);
        if today > now {
            today
        } else {
            let tomorrow = local_date.succ_opt().unwrap_or(local_date);
            resolve_local_day_hour(tomorrow, hour)
        }
    }

    fn sleep_until<'a>(
        &'a self,
        deadline: DateTime<Utc>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        let wait = (deadline - Utc::now()).to_std().unwrap_or(Duration::ZERO);
        Box::pin(tokio::time::sleep(wait))
    }
}

struct FakeClockState {
    now: DateTime<Utc>,
    offset: FixedOffset,
    waiters: Vec<(DateTime<Utc>, oneshot::Sender<()>)>,
}

/// Deterministic clock with a configurable fixed local offset for tests.
#[derive(Clone)]
pub struct FakeClock {
    state: Arc<Mutex<FakeClockState>>,
}

impl FakeClock {
    pub fn new(start_utc: DateTime<Utc>, offset: FixedOffset) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeClockState {
                now: start_utc,
                offset,
                waiters: Vec::new(),
            })),
        }
    }

    /// Creates a UTC fake clock starting at `start_utc`.
    pub fn utc(start_utc: DateTime<Utc>) -> Self {
        Self::new(start_utc, FixedOffset::east_opt(0).unwrap())
    }

    /// Advances the clock forward by `dur` and wakes any sleepers whose deadline has arrived.
    pub fn advance(&self, dur: Duration) {
        let chrono_dur = chrono::Duration::from_std(dur).expect("duration fits chrono");
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.now += chrono_dur;
        wake_due(&mut st);
    }

    /// Sets the clock to `new_now` and wakes any sleepers whose deadline has arrived.
    pub fn set(&self, new_now: DateTime<Utc>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.now = new_now;
        wake_due(&mut st);
    }

    fn resolve_fixed(&self, date: NaiveDate, hour: u32) -> DateTime<Utc> {
        let offset = self.state.lock().unwrap_or_else(|e| e.into_inner()).offset;
        let naive = date.and_hms_opt(hour.min(23), 0, 0).expect("valid hour");
        offset
            .from_local_datetime(&naive)
            .single()
            .expect("fixed offset is unambiguous")
            .with_timezone(&Utc)
    }
}

fn wake_due(st: &mut FakeClockState) {
    let now = st.now;
    let mut still_waiting = Vec::with_capacity(st.waiters.len());
    for (deadline, tx) in st.waiters.drain(..) {
        if deadline <= now {
            let _ = tx.send(());
        } else {
            still_waiting.push((deadline, tx));
        }
    }
    st.waiters = still_waiting;
}

impl Clock for FakeClock {
    fn now_utc(&self) -> DateTime<Utc> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).now
    }

    fn prev_or_eq_daily_utc(&self, now: DateTime<Utc>, hour: u32) -> DateTime<Utc> {
        let offset = self.state.lock().unwrap_or_else(|e| e.into_inner()).offset;
        let local_date = now.with_timezone(&offset).date_naive();
        let today = self.resolve_fixed(local_date, hour);
        if today <= now {
            today
        } else {
            let yesterday = local_date.pred_opt().unwrap_or(local_date);
            self.resolve_fixed(yesterday, hour)
        }
    }

    fn next_daily_utc(&self, now: DateTime<Utc>, hour: u32) -> DateTime<Utc> {
        let offset = self.state.lock().unwrap_or_else(|e| e.into_inner()).offset;
        let local_date = now.with_timezone(&offset).date_naive();
        let today = self.resolve_fixed(local_date, hour);
        if today > now {
            today
        } else {
            let tomorrow = local_date.succ_opt().unwrap_or(local_date);
            self.resolve_fixed(tomorrow, hour)
        }
    }

    fn sleep_until<'a>(
        &'a self,
        deadline: DateTime<Utc>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        let rx = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if deadline <= st.now {
                None
            } else {
                let (tx, rx) = oneshot::channel();
                st.waiters.push((deadline, tx));
                Some(rx)
            }
        };
        Box::pin(async move {
            if let Some(rx) = rx {
                let _ = rx.await;
            }
        })
    }
}

/// Whether a task does heavy media/library work that must not overlap other heavy tasks or starve
/// active transcodes.
pub fn is_heavy_task(task_id: &str) -> bool {
    matches!(
        task_id,
        "RefreshLibrary" | crate::segments::extract::TASK_ID | crate::trickplay::TASK_ID
    )
}

/// Parses a trigger's interval in milliseconds, if it is a positive `IntervalTrigger`.
fn interval_duration(trigger: &TaskTriggerDto) -> Option<chrono::Duration> {
    if trigger.trigger_type != "IntervalTrigger" {
        return None;
    }
    let ticks = trigger.interval_ticks?;
    if ticks <= 0 {
        return None;
    }
    let ms = (ticks / 10_000).max(1);
    Some(chrono::Duration::milliseconds(ms))
}

/// Parses a trigger's local hour of day, if it is a `DailyTrigger`.
fn daily_hour(trigger: &TaskTriggerDto) -> Option<u32> {
    if trigger.trigger_type != "DailyTrigger" {
        return None;
    }
    Some(
        trigger
            .time_of_day_ticks
            .map(|t| (t / TICKS_PER_HOUR).clamp(0, 23) as u32)
            .unwrap_or(crate::trickplay::DAILY_HOUR),
    )
}

/// Computes the next UTC time a task is scheduled to run.
///
/// Returns `None` if the task is currently running or has no active triggers.
/// Overdue tasks are clamped to `startup_at + startup_grace` so server boot stays responsive.
/// A `startup_at` or a last start later than `now` (the clock was set back) is ignored, as it
/// would put the task off until the clock got there again.
pub fn compute_next_run_utc(
    task: &TaskInfoDto,
    clock: &dyn Clock,
    now: DateTime<Utc>,
    startup_at: DateTime<Utc>,
    startup_grace: Duration,
) -> Option<DateTime<Utc>> {
    if task.state == "Running" || task.triggers.is_empty() {
        return None;
    }
    let last_start = task
        .last_execution_result
        .as_ref()
        .and_then(|r| DateTime::parse_from_rfc3339(&r.start_time_utc).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .filter(|last| *last <= now);

    let startup_at = (startup_at <= now).then_some(startup_at);
    let grace = chrono::Duration::from_std(startup_grace).unwrap_or(chrono::Duration::zero());
    let earliest_auto = startup_at.map(|startup| startup + grace);

    let mut best: Option<DateTime<Utc>> = None;
    for trigger in &task.triggers {
        let raw_due = if let Some(interval) = interval_duration(trigger) {
            match last_start {
                Some(last) => last + interval,
                // Never run before: due as soon as the startup grace delay elapses.
                None => startup_at.unwrap_or(now),
            }
        } else if let Some(hour) = daily_hour(trigger) {
            match last_start {
                Some(last) => {
                    let last_slot = clock.prev_or_eq_daily_utc(now, hour);
                    if last < last_slot {
                        // Missed the most recent daily slot while the server was down.
                        last_slot
                    } else {
                        clock.next_daily_utc(now, hour)
                    }
                }
                // Never run before: anchor to the first occurrence after startup so waking at or
                // slightly after that exact slot fires it instead of skipping a whole day.
                // With no usable startup time there is nothing to anchor to: due now.
                None => match startup_at {
                    Some(startup) => clock.next_daily_utc(startup, hour),
                    None => clock.prev_or_eq_daily_utc(now, hour),
                },
            }
        } else {
            continue;
        };

        let effective = earliest_auto.map_or(raw_due, |earliest| raw_due.max(earliest));
        best = Some(match best {
            Some(prev) => prev.min(effective),
            None => effective,
        });
    }
    best
}

/// Bridge between [`TaskScheduler`] and the server's runtime (or a fake in tests).
pub trait TaskRunner: Send + Sync {
    /// Refreshes plugin tasks in `TaskManager`.
    fn sync_plugin_tasks(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;

    /// Whether there is enough transcode headroom to start a heavy background task.
    fn has_transcode_headroom(&self) -> bool;

    /// Marks `task_id` running (returning `false` if already running) and spawns its execution in
    /// the background. Must notify the scheduler when the task finishes.
    fn spawn_task(
        &self,
        task_id: String,
        started_at: DateTime<Utc>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>>;
}

/// Summary of one [`TaskScheduler::tick`] pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickOutcome {
    pub started: Vec<String>,
    pub deferred_for_heavy: Vec<String>,
    pub deferred_for_headroom: Vec<String>,
    pub next_wakeup: DateTime<Utc>,
}

/// Unified scheduler that drives all built-in and plugin tasks from one loop.
#[derive(Clone)]
pub struct TaskScheduler {
    tasks: TaskManager,
    clock: Arc<dyn Clock>,
    runner: Arc<dyn TaskRunner>,
    notify: Arc<Notify>,
    startup_at: DateTime<Utc>,
    startup_grace: Duration,
    headroom_recheck: Duration,
    plugin_poll_interval: Duration,
}

impl TaskScheduler {
    pub fn new(
        tasks: TaskManager,
        clock: Arc<dyn Clock>,
        runner: Arc<dyn TaskRunner>,
        notify: Arc<Notify>,
    ) -> Self {
        let startup_at = clock.now_utc();
        Self {
            tasks,
            clock,
            runner,
            notify,
            startup_at,
            startup_grace: DEFAULT_STARTUP_GRACE,
            headroom_recheck: DEFAULT_HEADROOM_RECHECK,
            plugin_poll_interval: DEFAULT_PLUGIN_POLL_INTERVAL,
        }
    }

    pub fn with_startup_at(mut self, startup_at: DateTime<Utc>) -> Self {
        self.startup_at = startup_at;
        self
    }

    pub fn with_startup_grace(mut self, grace: Duration) -> Self {
        self.startup_grace = grace;
        self
    }

    pub fn with_headroom_recheck(mut self, recheck: Duration) -> Self {
        self.headroom_recheck = recheck;
        self
    }

    pub fn with_plugin_poll_interval(mut self, interval: Duration) -> Self {
        self.plugin_poll_interval = interval;
        self
    }

    /// Evaluates every task once, starting due tasks when allowed, and returns when to wake next.
    pub async fn tick(&self) -> TickOutcome {
        self.runner.sync_plugin_tasks().await;
        let all_tasks = self.tasks.list_raw().await;
        // Read after the tasks, so that none of their runs looks like one from the future.
        let now = self.clock.now_utc();

        let mut heavy_running = all_tasks
            .iter()
            .any(|t| t.state == "Running" && is_heavy_task(&t.id));

        let poll_dur =
            chrono::Duration::from_std(self.plugin_poll_interval).unwrap_or(chrono::Duration::seconds(60));
        let recheck_dur =
            chrono::Duration::from_std(self.headroom_recheck).unwrap_or(chrono::Duration::seconds(30));

        let mut next_wakeup = now + poll_dur;
        let mut due: Vec<(DateTime<Utc>, String)> = Vec::new();

        for task in &all_tasks {
            if let Some(due_at) =
                compute_next_run_utc(task, self.clock.as_ref(), now, self.startup_at, self.startup_grace)
            {
                if due_at <= now {
                    due.push((due_at, task.id.clone()));
                } else if due_at < next_wakeup {
                    next_wakeup = due_at;
                }
            }
        }

        // Most overdue first; task id breaks ties deterministically.
        due.sort();

        let mut started = Vec::new();
        let mut deferred_for_heavy = Vec::new();
        let mut deferred_for_headroom = Vec::new();

        for (_, task_id) in due {
            let heavy = is_heavy_task(&task_id);
            if heavy && heavy_running {
                trace!(task = %task_id, "waiting for running heavy task to finish");
                deferred_for_heavy.push(task_id);
                continue;
            }
            if heavy && !self.runner.has_transcode_headroom() {
                debug!(task = %task_id, "deferring heavy scheduled task while transcodes are busy");
                let retry_at = now + recheck_dur;
                if retry_at < next_wakeup {
                    next_wakeup = retry_at;
                }
                deferred_for_headroom.push(task_id);
                continue;
            }
            if self.runner.spawn_task(task_id.clone(), now).await {
                if heavy {
                    heavy_running = true;
                }
                started.push(task_id);
            }
        }

        TickOutcome {
            started,
            deferred_for_heavy,
            deferred_for_headroom,
            next_wakeup,
        }
    }

    /// Runs the scheduler loop in a background task until aborted or dropped.
    pub fn spawn(self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                let outcome = self.tick().await;
                let notified = self.notify.notified();
                tokio::select! {
                    () = self.clock.sleep_until(outcome.next_wakeup) => {}
                    () = notified => {}
                }
            }
        })
    }
}
