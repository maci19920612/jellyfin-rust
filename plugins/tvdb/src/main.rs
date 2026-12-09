//! The plugin process: logs to stderr, speaks the plugin protocol on stdin/stdout.

use jellyfin_rust_plugin_tvdb::plugin::TvdbPlugin;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    jf_plugin_sdk::serve::serve(TvdbPlugin::default()).await
}
