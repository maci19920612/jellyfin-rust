mod build_info;
mod config;

use std::net::SocketAddr;

use axum::response::Redirect;
use axum::routing::get;
use clap::Parser;
use jf_api::routes::dlna;
use jf_api::{build_router, AppState};
use tokio::net::TcpListener;
use tower_http::services::{ServeDir, ServeFile};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::{CliArgs, Command, ImportArgs, MediaIsolation, ServerConfig};

fn main() -> anyhow::Result<()> {
    // The server binary is also its media worker: `jf-server __media-worker` runs one media job
    // from stdin, before any logging, runtime or configuration of the server is set up.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == jf_media::worker::WORKER_ARG)
    {
        std::process::exit(jf_media::worker::worker_main());
    }
    // `jf-server __plugin-launch …` sandboxes itself and becomes a plugin.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == jf_plugins::launch::LAUNCH_ARG)
    {
        std::process::exit(jf_plugins::launch::launch_main());
    }
    let args = CliArgs::parse();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            tracing_subscriber::fmt()
                .with_env_filter(
                    EnvFilter::try_from_default_env()
                        .unwrap_or_else(|_| EnvFilter::new("info,tower_http=info,sqlx=warn")),
                )
                .init();
            // Initialize native FFmpeg (libavformat/libavcodec/libavutil) once at startup.
            jf_media::ensure_ffmpeg_init();
            let cfg = ServerConfig::load(&args)?;
            set_media_isolation(&cfg)?;
            match &args.command {
                Some(Command::ImportJellyfin(import)) => import_jellyfin(&cfg, import).await,
                None => serve(cfg).await,
            }
        })
}

fn set_media_isolation(cfg: &ServerConfig) -> anyhow::Result<()> {
    match cfg.media_isolation {
        MediaIsolation::Process => {
            jf_media::worker::set_worker_executable(Some(std::env::current_exe()?));
            info!("media decoding runs in a worker process per job");
        }
        MediaIsolation::InProcess => {
            warn!("media decoding runs inside the server process (media_isolation = in-process)");
        }
    }
    Ok(())
}

/// `jf-server import-jellyfin`: imports from an upstream Jellyfin data folder and prints a
/// summary. A dry run against a data folder without a database uses an empty in-memory one,
/// so it creates no files.
async fn import_jellyfin(cfg: &ServerConfig, import: &ImportArgs) -> anyhow::Result<()> {
    let db_path = cfg.data_dir.join("jellyfin.db");
    let db = if import.dry_run && !db_path.exists() {
        jf_db::connect_in_memory().await?
    } else {
        std::fs::create_dir_all(&cfg.data_dir)?;
        jf_db::connect(&db_path).await?
    };
    let opts = jf_import::ImportOptions {
        from: import.from.clone(),
        metadata_dir: import.metadata_dir.clone(),
        path_maps: import.map_path.clone(),
        media_dir: cfg.media_dir.clone(),
        data_dir: cfg.data_dir.clone(),
        no_metadata: import.no_metadata,
        dry_run: import.dry_run,
    };
    let report = jf_import::run_import(&db, &opts).await?;
    print!("{}", report.summary());
    Ok(())
}

async fn serve(cfg: ServerConfig) -> anyhow::Result<()> {
    std::fs::create_dir_all(&cfg.data_dir)?;
    config::check_media_and_data_dirs(&cfg.media_dir, &cfg.data_dir)?;
    let db_path = cfg.data_dir.join("jellyfin.db");
    let db = jf_db::connect(&db_path).await?;
    let server_id = db
        .get_config("server_id")
        .await?
        .unwrap_or_else(jf_db::new_id);

    // Keys from earlier versions are in plain text and authenticate only once hashed. A failure
    // stops startup rather than leaving them in the database.
    let hashed = jf_auth::ensure_api_keys_hashed(&db).await?;
    if hashed > 0 {
        info!(count = hashed, "hashed API keys stored in plain text");
        // The old values stay in freed pages of the file until it is rewritten.
        if let Err(e) = db.vacuum().await {
            warn!(error = %e, "could not compact the database; old API keys may remain on disk");
        }
    }

    let stream_token_secret = jf_auth::stream_token::load_or_create_secret(&db).await?;

    let user_plugins = cfg.data_dir.join("plugins");
    let bundled_plugins = cfg.bundled_plugins_dir();
    let found = jf_plugins::discover(bundled_plugins.as_deref(), &user_plugins);
    match jf_plugins::sync_registry(&db, &found).await {
        Ok(()) => {
            for p in &found {
                info!(
                    plugin = %p.manifest.name,
                    version = %p.manifest.version,
                    source = p.source.as_str(),
                    problems = %p.problems.join("; "),
                    "discovered plugin"
                );
            }
        }
        Err(e) => warn!(error = %e, "plugin discovery failed"),
    }

    match db.count_users_without_password().await {
        Ok(n) if n > 0 => warn!(
            "{n} account(s) have no password and can only sign in from this machine until one \
             is set. A reverse proxy or tunnel on this machine must send X-Forwarded-For, or \
             every client it forwards counts as this machine"
        ),
        Ok(_) => {}
        Err(e) => warn!(error = %e, "could not check for accounts without a password"),
    }

    match db.migrate_people_json().await {
        Ok(0) => {}
        Ok(n) => tracing::info!("linked the cast of {n} items to people"),
        Err(e) => tracing::warn!("could not link casts to people: {e}"),
    }
    match db.backfill_parental_rating_values().await {
        Ok(n) if n > 0 => info!(count = n, "backfilled parental rating values"),
        Ok(_) => {}
        Err(e) => warn!(error = %e, "parental rating backfill failed"),
    }
    if let Err(e) = jf_api::trickplay::settings::migrate_admin_config(&db).await {
        warn!(error = %e, "could not move the saved trickplay settings into the typed settings");
    }

    let setup_token = if db.is_startup_wizard_completed().await? {
        None
    } else {
        let token = jf_auth::generate_token();
        warn!("Setup token (needed to run the setup wizard from another device): {token}");
        warn!(
            "A reverse proxy or tunnel on this machine must send X-Forwarded-For: without it, \
             every client it forwards counts as local and can run the setup wizard \
             without the token"
        );
        Some(token)
    };

    let configured_hwaccel = cfg.parsed_hwaccel();
    if let Some(device) = &cfg.hwaccel_device
        && !configured_hwaccel.takes_device()
    {
        warn!(device, hwaccel = %configured_hwaccel, "hwaccel_device is ignored: this backend takes no device");
    }
    // Opens the GPU and encodes a few frames, so that a backend that does not work is reported
    // here, once, and transcodes use libx264 right away.
    let hwaccel = jf_media::check_hwaccel(configured_hwaccel, cfg.hwaccel_device.clone()).await;
    let state = AppState::with_options(
        db,
        cfg.data_dir.clone(),
        hwaccel,
        cfg.tmdb_api_key.clone(),
    )
    .with_hwaccel_device(cfg.hwaccel_device.clone())
    .with_media_dir(cfg.media_dir.clone())
    .with_dlna_enabled(cfg.enable_dlna)
    .with_trusted_proxies(cfg.parsed_trusted_proxies()?)
    .with_transcode_limits(cfg.transcode_limits())
    .with_setup_token(setup_token)
    .with_stream_token_secret(stream_token_secret)
    .with_build_info(build_info::COMMIT, build_info::DIRTY);

    // Stops idle HLS sessions and keeps the transcode directory under its cap until exit.
    state.transcode.spawn_background_reaper();

    // Plugins run as sandboxed child processes, launched through this binary.
    let plugin_host = jf_plugins::PluginHost::new(
        state.db.clone(),
        jf_plugins::Launcher::Sandboxed { server_exe: std::env::current_exe()? },
        cfg.data_dir.join("plugin-data"),
        jf_plugin_sdk::ServerInfo {
            name: "Jellyfin Rust".into(),
            version: state.server_version.clone(),
        },
        state.db.get_config("metadata_language").await?.unwrap_or_else(|| "en".into()),
        state.db.get_config("metadata_country").await?.unwrap_or_else(|| "US".into()),
    );
    let state = state.with_plugins(plugin_host.clone());
    // Restore persisted last-run results before serving HTTP or starting the scheduler.
    state.tasks.load_persisted_runs().await;
    // Unified scheduler for all built-in and plugin scheduled tasks (including daily trickplay).
    state.spawn_task_scheduler();
    // Video thumbnails taken before they were grabbed at 10 % of the runtime are taken again,
    // in the background; the old ones are served until then.
    {
        let state = state.clone();
        tokio::spawn(async move {
            jf_api::screen_grab::migrate(&state).await;
        });
    }
    {
        let host = plugin_host.clone();
        tokio::spawn(async move { host.start_all().await });
    }

    if cfg.enable_dlna {
        dlna::spawn_ssdp_responder(server_id.clone(), cfg.port);
    }

    let mut app = build_router(state.clone());

    if let Some(web_dir) = &cfg.web_dir {
        if web_dir.is_dir() {
            info!(dir = %web_dir.display(), "serving Rust WASM web frontend at /web");
            let index = web_dir.join("index.html");
            let service = ServeDir::new(web_dir).fallback(ServeFile::new(index));
            app = app
                .route("/", get(|| async { Redirect::temporary("/web/index.html") }))
                .nest_service("/web", service)
                .layer(axum::middleware::from_fn(jf_api::security_headers));
        } else {
            warn!(dir = %web_dir.display(), "configured web_dir does not exist");
        }
    }

    let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port).parse()?;
    let listener = TcpListener::bind(addr).await?;
    info!(
        %addr,
        server_id = %server_id,
        version = %state.server_version,
        commit = %build_info::format_commit(&state.build_commit, state.build_dirty),
        dirty = state.build_dirty,
        hwaccel = %hwaccel,
        data_dir = %cfg.data_dir.display(),
        media_dir = %cfg.media_dir.display(),
        "Jellyfin Rust server listening"
    );

    let cleanup_state = state.clone();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            info!("shutting down Jellyfin Rust server");
            cleanup_state.transcode.cleanup_all().await;
            cleanup_state.plugins.shutdown_all().await;
        })
        .await?;

    Ok(())
}
