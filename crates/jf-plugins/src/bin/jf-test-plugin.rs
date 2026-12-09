//! A plugin for the host's tests. Its behaviour is chosen by the `mode` setting.

use jf_plugin_sdk::serve::{serve, Context, Plugin};
use jf_plugin_sdk::*;
use serde_json::Value;

struct TestPlugin;

fn mode(settings: &Value) -> String {
    settings.get("mode").and_then(Value::as_str).unwrap_or("ok").to_owned()
}

impl Plugin for TestPlugin {
    async fn initialize(
        &self,
        params: InitializeParams,
        _ctx: Context,
    ) -> Result<InitializeResult, RpcError> {
        let message = match mode(&params.settings).as_str() {
            // The environment variable names the plugin was started with.
            "env" => {
                let mut keys: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
                keys.sort();
                Some(keys.join(","))
            }
            // Whether it may read `probeRead` and write into its data directory.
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
            capabilities: vec![Capability::Metadata],
            ready: true,
            message,
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    serve(TestPlugin).await
}
