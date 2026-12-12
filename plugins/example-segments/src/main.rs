//! An example jellyfin-rust segment provider: Intro, Outro and other segments for episodes and
//! movies, read from `segments.json` in its own folder. It shows the `segments` capability: the
//! server sends what it knows about an item (names, numbers, provider ids, runtime, chapters),
//! never the file, and stores the segments the plugin answers with.

use std::collections::HashMap;

use jf_plugin_sdk::serve::{serve, Context, Plugin};
use jf_plugin_sdk::*;
use serde::Deserialize;

/// One entry of `segments.json`: a type and its start and end in seconds.
#[derive(Debug, Clone, Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    segment_type: SegmentType,
    start: f64,
    end: f64,
}

struct Example {
    /// Keyed by lowercase `<series> S01E03` for episodes and the title for movies.
    entries: HashMap<String, Vec<Entry>>,
}

impl Example {
    /// Reads `{ "<series> S01E03": [ { "type": "Intro", "start": 20, "end": 50 } ], "<movie>": [...] }`.
    fn load(path: &str) -> std::io::Result<Example> {
        let raw = std::fs::read_to_string(path)?;
        let file: HashMap<String, Vec<Entry>> = serde_json::from_str(&raw).map_err(std::io::Error::other)?;
        let entries = file.into_iter().map(|(key, list)| (key.trim().to_lowercase(), list)).collect();
        Ok(Example { entries })
    }

    /// The `segments.json` key of an item.
    fn key(params: &SegmentsParams) -> Option<String> {
        let lookup = &params.lookup;
        let key = match params.kind {
            ItemKind::Episode => {
                let series = lookup.series.as_ref()?;
                format!(
                    "{} S{:02}E{:02}",
                    series.name,
                    lookup.parent_index_number?,
                    lookup.index_number?
                )
            }
            ItemKind::Movie => lookup.name.clone(),
            _ => return None,
        };
        Some(key.trim().to_lowercase())
    }
}

impl Plugin for Example {
    async fn initialize(&self, _params: InitializeParams, _ctx: Context) -> Result<InitializeResult, RpcError> {
        Ok(InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![Capability::Segments],
            ready: true,
            message: None,
        })
    }

    async fn get_segments(&self, params: SegmentsParams, ctx: Context) -> Result<SegmentsResult, RpcError> {
        let Some(entries) = Example::key(&params).and_then(|key| self.entries.get(&key)) else {
            ctx.log("debug", &format!("no segments for {}", params.lookup.name));
            return Ok(SegmentsResult::default());
        };
        Ok(SegmentsResult {
            segments: entries
                .iter()
                .map(|e| SegmentInfo::from_seconds(e.segment_type, e.start, e.end))
                .collect(),
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    // The server starts plugins with their own folder as the working directory.
    let plugin = Example::load("segments.json")?;
    eprintln!("example segments plugin started with {} entries", plugin.entries.len());
    serve(plugin).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use jf_plugin_sdk::testing::harness;
    use serde_json::json;

    // `cargo test` runs in the package folder, where segments.json is.
    #[tokio::test]
    async fn answers_with_the_episodes_segments() {
        let h = harness(Example::load("segments.json").unwrap());
        let init: InitializeResult =
            h.client.request(methods::INITIALIZE, json!({ "protocolVersion": 1 }), None).await.unwrap();
        assert_eq!(init.capabilities, [Capability::Segments]);

        let params = json!({
            "kind": "Episode",
            "lookup": { "name": "Show - S01E03", "indexNumber": 3, "parentIndexNumber": 1, "series": { "name": "Show" } },
            "runtimeTicks": 1_800_000_000i64
        });
        let got: SegmentsResult = h.client.request(methods::SEGMENTS_GET, params, None).await.unwrap();
        assert_eq!(got.segments, [SegmentInfo::from_seconds(SegmentType::Intro, 20.0, 50.0)]);
    }

    #[tokio::test]
    async fn knows_nothing_about_other_items() {
        let h = harness(Example::load("segments.json").unwrap());
        let params = json!({ "kind": "Movie", "lookup": { "name": "Unknown Movie" } });
        let got: SegmentsResult = h.client.request(methods::SEGMENTS_GET, params, None).await.unwrap();
        assert!(got.segments.is_empty());
    }
}
