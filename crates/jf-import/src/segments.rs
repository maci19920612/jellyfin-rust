//! Upstream media segments (intros, credits and so on, from Intro Skipper or another segment
//! provider), matched to jellyfin-rust items by path.

use std::collections::BTreeSet;

use jf_db::{Db, MediaSegmentDto, MediaSegmentRow};

use crate::items::PathIndex;
use crate::paths::normalize_guid;
use crate::report::ImportReport;
use crate::upstream::Upstream;

/// Upstream `MediaSegmentType` names, by number.
const SEGMENT_TYPES: [&str; 6] = ["Unknown", "Commercial", "Preview", "Recap", "Outro", "Intro"];

/// jellyfin-rust stores imported segments under this provider id prefix, followed by upstream's
/// `SegmentProviderId` (the server's `segments::IMPORT_PROVIDER_PREFIX`).
const PROVIDER_PREFIX: &str = "import:";

/// `MediaSegments` columns: Id, ItemId, Type, StartTicks, EndTicks, SegmentProviderId.
type SegmentColumns = (String, String, i64, i64, i64, String);

/// Copies upstream's segments of matched items. Each matched item's imported segments are
/// replaced with upstream's current ones, so importing again neither adds copies nor keeps
/// segments upstream no longer has.
pub(crate) async fn import_segments(
    db: &Db,
    up: &Upstream,
    index: &PathIndex,
    report: &mut ImportReport,
) -> anyhow::Result<()> {
    if !up.has_media_segments_table {
        return Ok(());
    }
    let rows: Vec<SegmentColumns> = sqlx::query_as(
        "SELECT Id, ItemId, Type, StartTicks, EndTicks, SegmentProviderId FROM MediaSegments",
    )
    .fetch_all(&up.pool)
    .await?;

    let mut segments: Vec<MediaSegmentRow> = Vec::new();
    for (id, item_id, segment_type, start, end, provider) in rows {
        let Some(local) = index.local_id(&item_id) else {
            report.segments_skipped += 1;
            if let Some(path) = index.upstream_path(&item_id) {
                report.unmatched.entry(path.to_string()).or_default().insert("media segments");
            }
            continue;
        };
        let Some(segment_type) = usize::try_from(segment_type).ok().and_then(|n| SEGMENT_TYPES.get(n)) else {
            report.segments_skipped += 1;
            continue;
        };
        let id = normalize_guid(&id);
        if start < 0 || end <= start || id.len() != 32 {
            report.segments_skipped += 1;
            continue;
        }
        // Upstream's provider ids are 32 hex digits (an MD5 of the provider's name).
        let provider: String = provider.chars().filter(char::is_ascii_alphanumeric).collect();
        segments.push(MediaSegmentRow {
            segment: MediaSegmentDto {
                id,
                item_id: local.to_string(),
                segment_type: segment_type.to_string(),
                start_ticks: start,
                end_ticks: end,
            },
            provider_id: format!("{PROVIDER_PREFIX}{}", provider.to_ascii_lowercase()),
        });
    }
    let matched: Vec<String> = index.local_ids().map(str::to_owned).collect::<BTreeSet<_>>().into_iter().collect();
    report.segments_imported += db.replace_imported_segments(&matched, &segments).await?;
    Ok(())
}
