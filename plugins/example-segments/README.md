# Example segment provider (Rust)

A plugin with the `segments` capability, written with
[`jf-plugin-sdk`](../../crates/jf-plugin-sdk): it answers
[`segments.get`](../../docs/plugins/protocol.md#segmentsget) with the intros, credits and other
segments listed in `segments.json`, so the web player (and other clients) show **Skip Intro** for
files without chapters. The server never sends the file: it sends the item's names, numbers,
provider ids, runtime and chapter names.

`segments.json` maps an episode (`<series name> S01E03`) or a movie (its title) to segments, with
times in seconds and one of the types `Intro`, `Outro`, `Recap`, `Preview`, `Commercial` or
`Unknown`:

```json
{
  "Show S01E03": [{ "type": "Intro", "start": 20, "end": 50 }],
  "Example Movie": [{ "type": "Intro", "start": 0, "end": 45.5 }]
}
```

```sh
cargo test -p jf-plugin-example-segments          # tests through the SDK harness
cargo build --release -p jf-plugin-example-segments
mkdir -p /path/to/appData/plugins/example-segments
cp plugin.json segments.json ../../target/release/jf-plugin-example-segments /path/to/appData/plugins/example-segments/
```

Then restart the server, enable the plugin in Dashboard → Plugins, and run **Media Segment Scan**
in Dashboard → Scheduled Tasks (or refresh an item). New items get the plugin's segments when a
library scan finds them.

License: MIT OR Apache-2.0.
