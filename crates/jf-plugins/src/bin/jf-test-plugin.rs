//! A plugin for the host's tests. Its behaviour is chosen by the `mode` setting:
//!
//! - `ok`: a metadata provider answering from the lookup (`name + " (test)"`), with images,
//!   episode lists and a task;
//! - `crash-on-init`, `crash-after-first`: exits during `initialize`, or on the second call;
//! - `hang`: `metadata.get` sleeps `lookup.indexNumber` ms (default 10 s), tracking how many
//!   calls run at once; `metadata.search` returns that maximum as the result's name;
//! - `garbage`, `huge`: `metadata.get` writes a non-JSON line, or a 9 MiB line, to stdout;
//! - `stderr-flood`: `metadata.get` writes 1000 long lines to stderr first;
//! - `reject-config`: rejects `configure` with an error on `apiKey`;
//! - `not-ready`: initializes with `ready: false`;
//! - `env`, `probe-fs`: report the environment, or what the sandbox allows, in `initialize`.
//!
//! `segments.get` answers from settings: `segments` maps a file name to its segments;
//! `segmentsCounter: true` answers an Intro from 0 to n seconds on the n-th call;
//! `segmentsFail: true` fails.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use jf_plugin_sdk::serve::{serve, Context, Plugin};
use jf_plugin_sdk::*;
use serde_json::{json, Value};

#[derive(Default)]
struct TestPlugin {
    settings: Mutex<Value>,
    calls: AtomicUsize,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    segment_calls: AtomicUsize,
}

impl TestPlugin {
    fn setting(&self, key: &str) -> Option<Value> {
        self.settings.lock().unwrap().get(key).cloned()
    }

    fn mode(&self) -> String {
        self.setting("mode").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_else(|| "ok".into())
    }
}

fn mode_of(settings: &Value) -> String {
    settings.get("mode").and_then(Value::as_str).unwrap_or("ok").to_owned()
}

impl Plugin for TestPlugin {
    async fn initialize(
        &self,
        params: InitializeParams,
        _ctx: Context,
    ) -> Result<InitializeResult, RpcError> {
        *self.settings.lock().unwrap() = params.settings.clone();
        let mut ready = true;
        let message = match mode_of(&params.settings).as_str() {
            "crash-on-init" => std::process::exit(3),
            "not-ready" => {
                ready = false;
                Some("API key missing".to_owned())
            }
            "env" => {
                let mut keys: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
                keys.sort();
                Some(keys.join(","))
            }
            "probe-fs" => {
                let read = params
                    .settings
                    .get("probeRead")
                    .and_then(Value::as_str)
                    .map(|p| std::fs::read(p).is_ok())
                    .unwrap_or(false);
                let data = std::env::var("JF_PLUGIN_DATA_DIR").unwrap_or_default();
                let write = std::fs::write(std::path::Path::new(&data).join("ok"), b"ok").is_ok();
                Some(format!("read={read} write={write}"))
            }
            _ => None,
        };
        Ok(InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![
                Capability::Metadata,
                Capability::Images,
                Capability::EpisodeList,
                Capability::Tasks,
                Capability::Segments,
            ],
            ready,
            message,
        })
    }

    async fn configure(&self, params: ConfigureParams, _ctx: Context) -> Result<(), RpcError> {
        if self.mode() == "reject-config" || mode_of(&params.settings) == "reject-config" {
            let mut e = RpcError::invalid_params("invalid settings".into());
            e.data = Some(json!({ "fields": { "apiKey": "The test plugin rejected this key" } }));
            return Err(e);
        }
        *self.settings.lock().unwrap() = params.settings;
        Ok(())
    }

    async fn search(&self, params: SearchParams, _ctx: Context) -> Result<Vec<RemoteSearchResult>, RpcError> {
        if self.mode() == "hang" {
            let max = self.max_in_flight.load(Ordering::SeqCst);
            return Ok(vec![RemoteSearchResult { name: max.to_string(), ..Default::default() }]);
        }
        if self.mode() == "fail-search" {
            return Err(RpcError::new(error_codes::INTERNAL_ERROR, "search failed on purpose"));
        }
        Ok(vec![RemoteSearchResult {
            name: format!("{} (test)", params.name),
            production_year: params.year,
            provider_ids: [("Test".to_owned(), "42".to_owned())].into(),
            ..Default::default()
        }])
    }

    async fn get_metadata(&self, params: GetParams, ctx: Context) -> Result<GetResult, RpcError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        match self.mode().as_str() {
            "crash-after-first" if call > 0 => std::process::exit(4),
            "hang" => {
                let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_in_flight.fetch_max(now, Ordering::SeqCst);
                let ms = params.lookup.index_number.unwrap_or(10_000) as u64;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(ms)) => {}
                    _ = ctx.cancel.cancelled() => {}
                }
                self.in_flight.fetch_sub(1, Ordering::SeqCst);
            }
            "garbage" => {
                println!("this is not JSON");
                let _ = std::io::stdout().flush();
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            "huge" => {
                let line = "a".repeat(9 * 1024 * 1024);
                println!("{line}");
                let _ = std::io::stdout().flush();
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            "stderr-flood" => {
                let line = "x".repeat(5000);
                for i in 0..1000 {
                    eprintln!("{i} {line}");
                }
            }
            _ => {}
        }
        if params.kind == ItemKind::Person {
            return Ok(GetResult {
                item: Some(ItemMetadata {
                    name: Some(params.lookup.name.clone()),
                    overview: Some("From the test plugin".into()),
                    premiere_date: Some("1970-03-04".into()),
                    production_locations: vec!["Testville".into()],
                    provider_ids: [("Test".to_owned(), "p42".to_owned())].into(),
                    ..Default::default()
                }),
            });
        }
        Ok(GetResult {
            item: Some(ItemMetadata {
                name: Some(format!("{} (test)", params.lookup.name)),
                overview: Some("From the test plugin".into()),
                genres: vec!["Testing".into()],
                // Shows the episode order the server sent, for items under a series.
                tags: params
                    .lookup
                    .series
                    .as_ref()
                    .map(|s| format!("order:{}", s.display_order.as_deref().unwrap_or("default")))
                    .into_iter()
                    .collect(),
                provider_ids: [("Test".to_owned(), "42".to_owned())].into(),
                // Cast and crew from the settings, for the people tests.
                people: self.setting("people").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default(),
                ..Default::default()
            }),
        })
    }

    async fn list_images(&self, _params: ImagesParams, _ctx: Context) -> Result<Vec<RemoteImage>, RpcError> {
        let url = self
            .setting("imageUrl")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "https://images.example.invalid/poster.jpg".into());
        Ok(vec![RemoteImage { image_type: ImageType::Primary, url, ..Default::default() }])
    }

    async fn list_episodes(&self, _params: EpisodesParams, _ctx: Context) -> Result<EpisodeListResult, RpcError> {
        let episodes = self
            .setting("episodes")
            .and_then(|v| serde_json::from_value::<Vec<EpisodeInfo>>(v).ok())
            .unwrap_or_default();
        let mut seasons: Vec<i32> = episodes.iter().map(|e| e.season_number).collect();
        seasons.sort();
        seasons.dedup();
        Ok(EpisodeListResult { seasons, episodes, remove_all_missing: false })
    }

    async fn get_segments(&self, params: SegmentsParams, _ctx: Context) -> Result<SegmentsResult, RpcError> {
        let call = self.segment_calls.fetch_add(1, Ordering::SeqCst) as i64 + 1;
        let flag = |key: &str| self.setting(key).and_then(|v| v.as_bool()).unwrap_or(false);
        if flag("segmentsFail") {
            return Err(RpcError::internal("segments failed on purpose".into()));
        }
        if flag("segmentsCounter") {
            let intro = SegmentInfo { segment_type: SegmentType::Intro, start_ticks: 0, end_ticks: call * TICKS_PER_SECOND };
            return Ok(SegmentsResult { segments: vec![intro] });
        }
        let file = params.lookup.path.unwrap_or_default();
        let segments = self
            .setting("segments")
            .and_then(|by_file| by_file.get(&file).cloned())
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        Ok(SegmentsResult { segments })
    }

    async fn run_task(&self, params: TaskRunParams, ctx: Context) -> Result<TaskRunResult, RpcError> {
        ctx.report_progress(50.0);
        // Lets tests watch the progress while the task runs.
        if let Some(ms) = self.setting("taskDelayMs").and_then(|v| v.as_u64()) {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        Ok(TaskRunResult {
            refresh: vec![RefreshTarget {
                kind: ItemKind::Series,
                provider_ids: [("Test".to_owned(), "42".to_owned())].into(),
            }],
            message: Some(format!("ran {}", params.key)),
        })
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> std::io::Result<()> {
    serve(TestPlugin::default()).await
}
