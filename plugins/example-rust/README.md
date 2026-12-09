# Example plugin (Rust)

The same plugin as [`example-python`](../example-python), written with
[`jf-plugin-sdk`](../../crates/jf-plugin-sdk): movie details from `movies.json`, with a
**Greeting** setting. [`docs/plugins/writing-a-plugin.md`](../../docs/plugins/writing-a-plugin.md)
walks through it.

```sh
cargo test -p jf-plugin-example            # tests through the SDK harness
cargo build --release -p jf-plugin-example
mkdir -p /path/to/appData/plugins/example-rust
cp plugin.json movies.json ../../target/release/jf-plugin-example /path/to/appData/plugins/example-rust/
```

Then restart the server and open Dashboard → Plugins.

License: MIT OR Apache-2.0.
