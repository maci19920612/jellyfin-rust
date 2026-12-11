//! Scheduled tasks (ports of upstream's UpdateTask and PurgeCacheTask).

use std::collections::HashSet;

use jf_plugin_sdk::serve::Context;
use jf_plugin_sdk::*;

use crate::client::TvdbError;
use crate::plugin::Runtime;

pub async fn run(rt: &Runtime, params: &TaskRunParams, ctx: &Context) -> Result<TaskRunResult, RpcError> {
    match params.key.as_str() {
        "CheckForMetadataUpdates" => check_for_updates(rt, ctx).await.map_err(|e| e.to_rpc()),
        "PurgeCache" => {
            rt.tvdb.cache.purge().await;
            Ok(TaskRunResult { message: Some("The cache was emptied.".into()), ..Default::default() })
        }
        other => Err(RpcError::new(error_codes::INVALID_PARAMS, format!("unknown task {other}"))),
    }
}

/// The records of each kind whose toggle is on that TheTVDB updated in the last
/// `metadataUpdateInHours` hours, for the server to refresh.
async fn check_for_updates(rt: &Runtime, ctx: &Context) -> Result<TaskRunResult, TvdbError> {
    ctx.report_progress(0.0);
    let s = &rt.settings;
    let since = chrono::Utc::now().timestamp() - (s.metadata_update_in_hours as i64) * 3600;
    let kinds = [
        (s.update_series_scheduled_task, "series", ItemKind::Series),
        (s.update_season_scheduled_task, "seasons", ItemKind::Season),
        (s.update_episode_scheduled_task, "episodes", ItemKind::Episode),
        (s.update_movie_scheduled_task, "movies", ItemKind::Movie),
        (s.update_person_scheduled_task, "people", ItemKind::Person),
    ];
    let mut refresh = Vec::new();
    let mut seen = HashSet::new();
    for (on, tvdb_type, kind) in kinds {
        if !on {
            continue;
        }
        for update in rt.tvdb.client.updates(since, Some(tvdb_type), Some("update")).await? {
            if update.record_id > 0 && seen.insert((kind.as_str(), update.record_id)) {
                refresh.push(RefreshTarget { kind, provider_ids: [("Tvdb".to_owned(), update.record_id.to_string())].into() });
            }
        }
    }
    ctx.report_progress(10.0);
    let message = format!("{} changed records", refresh.len());
    // The server refreshes the items; this part is done.
    ctx.report_progress(100.0);
    Ok(TaskRunResult { refresh, message: Some(message) })
}
