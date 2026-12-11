//! An example jellyfin-rust plugin: a metadata provider for movies that reads `movies.json` from
//! its own folder. See docs/plugins/writing-a-plugin.md for a walkthrough.

use std::collections::HashMap;
use std::sync::Mutex;

use jf_plugin_sdk::serve::{serve, Context, Plugin};
use jf_plugin_sdk::*;
use serde::Deserialize;
use serde_json::Value;

/// One entry of `movies.json`.
#[derive(Deserialize)]
struct Movie {
    overview: String,
    year: i32,
    #[serde(default)]
    genres: Vec<String>,
}

struct Example {
    /// Keyed by lowercase title.
    movies: HashMap<String, (String, Movie)>,
    greeting: Mutex<String>,
}

impl Example {
    /// Reads the movies from a JSON file: `{ "<title>": { "overview", "year", "genres" } }`.
    fn load(path: &str) -> std::io::Result<Example> {
        let raw = std::fs::read_to_string(path)?;
        let file: HashMap<String, Movie> = serde_json::from_str(&raw).map_err(std::io::Error::other)?;
        let movies = file.into_iter().map(|(title, m)| (title.to_lowercase(), (title, m))).collect();
        Ok(Example { movies, greeting: Mutex::new("Hello".into()) })
    }
}

fn greeting_from(settings: &Value) -> String {
    settings.get("greeting").and_then(Value::as_str).unwrap_or("Hello").to_owned()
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

    async fn configure(&self, params: ConfigureParams, _ctx: Context) -> Result<(), RpcError> {
        // The server restarts the plugin after saving settings, so this is only a check:
        // reject what you cannot use, with an error per field.
        if greeting_from(&params.settings).len() > 100 {
            let mut error = RpcError::invalid_params("invalid settings".into());
            error.data = Some(serde_json::json!({ "fields": { "greeting": "At most 100 characters" } }));
            return Err(error);
        }
        Ok(())
    }

    async fn get_metadata(&self, params: GetParams, ctx: Context) -> Result<GetResult, RpcError> {
        if params.kind != ItemKind::Movie {
            return Ok(GetResult { item: None });
        }
        let Some((title, movie)) = self.movies.get(&params.lookup.name.to_lowercase()) else {
            ctx.log("debug", &format!("no entry for {}", params.lookup.name));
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
    // Logs go to stderr: stdout carries only protocol messages.
    eprintln!("example plugin started");
    serve(plugin).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use jf_plugin_sdk::testing::harness;
    use serde_json::json;

    // `cargo test` runs in the package folder, where movies.json is.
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
        assert_eq!(item.name.as_deref(), Some("Example Movie"));
        assert_eq!(item.overview.as_deref(), Some("Hi! A film that exists only to test plugins."));
        assert_eq!(item.production_year, Some(2008));
    }

    #[tokio::test]
    async fn rejects_a_long_greeting() {
        let h = harness(Example::load("movies.json").unwrap());
        let err = h
            .client
            .request::<serde_json::Value>(methods::CONFIGURE, json!({ "settings": { "greeting": "x".repeat(101) } }), None)
            .await
            .unwrap_err();
        let jf_plugin_sdk::client::ClientError::Rpc(e) = err else { panic!("{err:?}") };
        assert_eq!(e.code, error_codes::INVALID_PARAMS);
        assert!(e.data.unwrap()["fields"]["greeting"].is_string());
    }
}
