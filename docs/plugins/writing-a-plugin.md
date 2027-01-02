# Writing a plugin

This tutorial builds a small **metadata provider** twice: once in Python with nothing but the
standard library, to show that any language works, and once in Rust with the `jf-plugin-sdk`
crate. Both versions answer movie details from a `movies.json` file in the plugin's folder and have
one setting, a greeting put in front of every overview, to show how settings reach a plugin.

The finished plugins are in [`plugins/example-python`](../../plugins/example-python) and
[`plugins/example-rust`](../../plugins/example-rust). The [protocol reference](protocol.md) has
every message and manifest field.

## 1. The manifest

Every plugin is a folder with a `plugin.json`. This is the Python version's:

```json
{
  "manifestVersion": 1,
  "id": "6c1ed18b-8aa5-4ad5-85a6-393e9245fefd",
  "name": "Example (Python)",
  "version": "1.0.0",
  "description": "Example metadata plugin written in plain Python: movie details from movies.json.",
  "author": "jellyfin-rust contributors",
  "license": "MIT OR Apache-2.0",
  "entry": "plugin.py",
  "protocol": 1,
  "capabilities": ["metadata"],
  "providerName": "Example (Python)",
  "kinds": ["Movie"],
  "settings": [
    { "key": "greeting", "label": "Greeting", "type": "text", "default": "Hello",
      "help": "Put in front of every overview, to show that settings reach the plugin." }
  ]
}
```

- `id` must be a GUID of your own. Make one with `uuidgen` (or
  `python3 -c 'import uuid; print(uuid.uuid4())'`) and never change it: the server stores the
  plugin's settings under it.
- `entry` is the program the server starts, relative to the folder.
- `capabilities: ["metadata"]` and `kinds: ["Movie"]` say the plugin answers `metadata.search` and
  `metadata.get` for movies. (This example implements only `metadata.get`; the server's Identify
  dialog simply gets "method not found" from it and moves on.)
- `settings` becomes the plugin's form in Dashboard → Plugins → Settings.

The data file, `movies.json`:

```json
{
  "Example Movie": { "overview": "A film that exists only to test plugins.", "year": 2008, "genres": ["Documentary", "Testing"] },
  "Another Example": { "overview": "The sequel nobody asked for.", "year": 2011, "genres": ["Comedy"] }
}
```

## 2. The Python version

[`plugin.py`](../../plugins/example-python/plugin.py) is about 90 lines. The parts that matter:

**Reading requests and writing answers.** The server writes one JSON-RPC message per line to stdin.
Requests have an `id` and need an answer with the same `id`; notifications (no `id`) need none.
Every answer is one line on stdout, flushed at once. Logs go to stderr, never stdout.

```python
def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

while True:
    line = sys.stdin.readline()
    if not line:
        return  # the server closed stdin
    message = json.loads(line)
    method, params = message.get("method"), message.get("params") or {}
    if "id" not in message:
        if method == "exit":
            return
        continue  # other notifications, such as $/cancelRequest
    ...
    send({"jsonrpc": "2.0", "id": message["id"], "result": handler(params)})
```

**`initialize`** is always the first request. It brings the settings (the manifest's defaults
overlaid with what the admin saved). Answer which capabilities work and whether the plugin is
ready:

```python
def initialize(params):
    global greeting
    greeting = (params.get("settings") or {}).get("greeting") or "Hello"
    return {"protocolVersion": 1, "capabilities": ["metadata"], "ready": True}
```

A plugin that needs, say, an API key it does not have answers `"ready": False, "message": "API key
missing"`; the dashboard then shows it as *Not configured* with that message.

**`configure`** lets the plugin check settings before the server saves them. Reject bad ones with
error `-32602` and a message per field; the dashboard shows each under its field. After a
successful save the server restarts the plugin, which gets the new settings in `initialize`, so
`configure` does not have to apply them.

```python
def configure(params):
    if len((params.get("settings") or {}).get("greeting") or "") > 100:
        raise RpcError(-32602, "invalid settings", {"fields": {"greeting": "At most 100 characters"}})
    return {}
```

**`metadata.get`** gets the item's kind and a `lookup` with what the server knows (its name, year,
provider ids, file name…). Answer `{"item": {...}}` with whatever fields you know, or
`{"item": null}`:

```python
def metadata_get(params):
    if params.get("kind") != "Movie":
        return {"item": None}
    name = (params.get("lookup") or {}).get("name", "")
    found = MOVIES.get(name.lower())
    if found is None:
        return {"item": None}
    title, movie = found
    return {"item": {
        "name": title,
        "overview": f"{greeting}! {movie['overview']}",
        "productionYear": movie["year"],
        "genres": movie.get("genres", []),
    }}
```

Unknown methods get error `-32601` ("method not found"), and `shutdown` is answered with `null`.

## 3. Try it by hand

A plugin is just a program reading stdin, so you can talk to it from a shell. From
`plugins/example-python`:

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"settings":{"greeting":"Hi"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"metadata.get","params":{"kind":"Movie","lookup":{"name":"Example Movie"}}}' \
  '{"jsonrpc":"2.0","method":"exit"}' \
  | ./plugin.py
```

```text
example plugin started
{"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1, "capabilities": ["metadata"], "ready": true}}
{"jsonrpc": "2.0", "id": 2, "result": {"item": {"name": "Example Movie", "overview": "Hi! A film that exists only to test plugins.", "productionYear": 2008, "genres": ["Documentary", "Testing"]}}}
```

The first line is the plugin's stderr; the others are its answers. The same input works for the
Rust version.

## 4. Install it

1. Copy the folder into the server's plugins directory (`/config/plugins/` in Docker):

   ```sh
   cp -R plugins/example-python /path/to/appData/plugins/example-python
   chmod +x /path/to/appData/plugins/example-python/plugin.py
   ```

2. Restart the server. Its log lists the plugin (`discovered plugin plugin=Example (Python)`).
3. Open **Dashboard → Plugins**: *Example (Python)* is *Disabled*, as every new plugin is. Press
   **Enable**, then open **Settings**, change the greeting and save.
4. In **Dashboard → Libraries**, edit a movie library. Under **Metadata downloaders** the plugin is
   listed after TheMovieDb; move it to the top (or turn TheMovieDb off).
5. Add a movie file named `Example Movie (2008).mkv` to the library, scan it, and open it: the
   overview starts with your greeting. **Refresh metadata** on the item asks the plugin again.

If something goes wrong, the card in Dashboard → Plugins says why, and the server log has the
plugin's stderr (see [Troubleshooting](README.md#troubleshooting)).

## 5. The Rust version, with `jf-plugin-sdk`

The SDK does the protocol work: it reads and writes messages, runs requests concurrently, handles
cancellation and progress, and has a test harness. A plugin implements the `Plugin` trait, one
async method per request, and calls `serve`.

`Cargo.toml` (inside this repository the example is a workspace member; elsewhere, point
`jf-plugin-sdk` at this repository's `crates/jf-plugin-sdk`, with a `path` or `git` dependency):

```toml
[package]
name = "jf-plugin-example"
version = "1.0.0"
edition = "2024"
license = "MIT OR Apache-2.0"

[dependencies]
jf-plugin-sdk = { path = "/path/to/jellyfin-rust/crates/jf-plugin-sdk" }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tokio = { version = "1", features = ["full"] }
```

`src/main.rs`, shortened (the full file is
[`plugins/example-rust/src/main.rs`](../../plugins/example-rust/src/main.rs)):

```rust
use jf_plugin_sdk::serve::{serve, Context, Plugin};
use jf_plugin_sdk::*;

struct Example {
    movies: HashMap<String, (String, Movie)>, // keyed by lowercase title
    greeting: Mutex<String>,
}

impl Plugin for Example {
    async fn initialize(&self, params: InitializeParams, _ctx: Context) -> Result<InitializeResult, RpcError> {
        *self.greeting.lock().unwrap() = greeting_from(&params.settings);
        Ok(InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![Capability::Metadata],
            ready: true,
            message: None,
        })
    }

    async fn get_metadata(&self, params: GetParams, _ctx: Context) -> Result<GetResult, RpcError> {
        let Some((title, movie)) = self.movies.get(&params.lookup.name.to_lowercase()) else {
            return Ok(GetResult { item: None });
        };
        let greeting = self.greeting.lock().unwrap().clone();
        Ok(GetResult {
            item: Some(ItemMetadata {
                name: Some(title.clone()),
                overview: Some(format!("{greeting}! {}", movie.overview)),
                production_year: Some(movie.year),
                genres: movie.genres.clone(),
                ..Default::default()
            }),
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    // The server starts plugins with their own folder as the working directory.
    let plugin = Example::load("movies.json")?;
    serve(plugin).await
}
```

Methods you do not implement answer "method not found". The `Context` passed to each method has
`cancel` (a token that fires when the server sends `$/cancelRequest`; the SDK also answers a
cancelled request for you), `report_progress(percent)` for tasks, and `log(level, message)`.

Build it and install the binary next to the manifest and data file:

```sh
cargo build --release -p jf-plugin-example
mkdir -p /path/to/appData/plugins/example-rust
cp plugins/example-rust/plugin.json plugins/example-rust/movies.json \
   target/release/jf-plugin-example /path/to/appData/plugins/example-rust/
```

Build the binary for the machine the server runs on (for the Docker image, a Linux build for the
container's architecture).

## 6. Test it

**With the SDK harness.** `jf_plugin_sdk::testing::harness` runs a plugin in-process on in-memory
pipes and gives you a client that speaks the protocol to it, so tests go through the same code as
the server. From the example's tests:

```rust
use jf_plugin_sdk::testing::harness;
use serde_json::json;

#[tokio::test]
async fn answers_with_the_greeting() {
    let h = harness(Example::load("movies.json").unwrap());
    let init: InitializeResult = h
        .client
        .request(methods::INITIALIZE, json!({ "protocolVersion": 1, "settings": { "greeting": "Hi" } }), None)
        .await
        .unwrap();
    assert!(init.ready);

    let got: GetResult = h
        .client
        .request(methods::METADATA_GET, json!({ "kind": "Movie", "lookup": { "name": "example movie" } }), None)
        .await
        .unwrap();
    let item = got.item.expect("a known title");
    assert_eq!(item.overview.as_deref(), Some("Hi! A film that exists only to test plugins."));
}
```

`h.notifications` receives what the plugin sends on its own, such as `$/progress`.

**By hand**, as in [step 3](#3-try-it-by-hand): pipe requests into the binary.

**Against a running server**: install the plugin, then watch Dashboard → Plugins and the server log
while you refresh an item. The repository's own tests also start both examples through the real
plugin host, including the sandbox (`cargo test -p jf-plugins --test integration examples::`).

## 7. Going further

- Answer `metadata.search` so the Identify dialog finds items by name.
- Add `images` (`images.list`), `episodeList` (`episodes.list`, for episode orders and missing
  episodes), `tasks` (`tasks.run`) or `segments` (`segments.get`, intros and credits for the
  Skip button). The [protocol reference](protocol.md) has an example of each.
- Declare `providerIds` and `externalUrls` so items get your ids and links.
- [`plugins/tvdb`](../../plugins/tvdb) is a complete plugin using all of them.
