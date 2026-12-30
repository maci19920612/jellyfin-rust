-- Last execution result of each scheduled task, so run times and outcomes survive restarts.
CREATE TABLE scheduled_task_runs (
    task_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    key TEXT NOT NULL,
    start_time_utc TEXT NOT NULL,
    end_time_utc TEXT NOT NULL,
    status TEXT NOT NULL,
    error_message TEXT
);
