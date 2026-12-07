use std::path::{Path, PathBuf};

use clap::Parser;
use jf_media::HwAccel;
use serde::{Deserialize, Serialize};

#[derive(Debug, Parser)]
#[command(name = "jf-server", about = "Jellyfin Media Server in Rust")]
pub struct CliArgs {
    /// Path to optional TOML config file
    #[arg(long, env = "JF_CONFIG")]
    pub config: Option<PathBuf>,

    /// Bind host address
    #[arg(long, env = "JF_HOST")]
    pub host: Option<String>,

    /// Bind TCP port
    #[arg(long, env = "JF_PORT")]
    pub port: Option<u16>,

    /// Directory for database, images, plugins, and transcode cache (app_data)
    #[arg(long, env = "JF_DATA_DIR")]
    pub data_dir: Option<PathBuf>,

    /// Read-only root directory for user media volumes
    #[arg(long, env = "JF_MEDIA_DIR")]
    pub media_dir: Option<PathBuf>,

    /// Directory containing compiled Rust WASM web frontend (dist/)
    #[arg(long, env = "JF_WEB_DIR")]
    pub web_dir: Option<PathBuf>,

    /// Hardware transcoding backend: none, videotoolbox, vaapi, nvenc
    #[arg(long, env = "JF_HWACCEL")]
    pub hwaccel: Option<String>,

    /// Optional TMDB API key for online metadata fetching
    #[arg(long, env = "JF_TMDB_API_KEY")]
    pub tmdb_api_key: Option<String>,

    /// Enable DLNA SSDP UDP responder on port 1900
    #[arg(long, env = "JF_ENABLE_DLNA")]
    pub enable_dlna: bool,

    /// Comma-separated IPs/CIDRs of reverse proxies whose X-Forwarded-For is trusted (loopback always is)
    #[arg(long, env = "JF_TRUSTED_PROXIES")]
    pub trusted_proxies: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub media_dir: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub hwaccel: String,
    pub tmdb_api_key: Option<String>,
    pub enable_dlna: bool,
    /// Comma-separated IPs/CIDRs of trusted reverse proxies.
    pub trusted_proxies: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let default_media_dir = std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Downloads"))
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("./media"));
        Self {
            host: "0.0.0.0".to_string(),
            port: 8096,
            data_dir: PathBuf::from("./app_data"),
            media_dir: default_media_dir,
            web_dir: None,
            hwaccel: "none".to_string(),
            tmdb_api_key: None,
            enable_dlna: false,
            trusted_proxies: String::new(),
        }
    }
}

impl ServerConfig {
    pub fn load(args: &CliArgs) -> anyhow::Result<Self> {
        let mut cfg = if let Some(path) = &args.config {
            load_toml(path)?
        } else {
            Self::default()
        };

        if let Some(host) = &args.host {
            cfg.host = host.clone();
        }
        if let Some(port) = args.port {
            cfg.port = port;
        }
        if let Some(data_dir) = &args.data_dir {
            cfg.data_dir = data_dir.clone();
        }
        if let Some(media_dir) = &args.media_dir {
            cfg.media_dir = media_dir.clone();
        }
        if let Some(web_dir) = &args.web_dir {
            cfg.web_dir = Some(web_dir.clone());
        }
        if let Some(hw) = &args.hwaccel {
            cfg.hwaccel = hw.clone();
        }
        if let Some(tmdb) = &args.tmdb_api_key {
            cfg.tmdb_api_key = Some(tmdb.clone());
        }
        if args.enable_dlna {
            cfg.enable_dlna = true;
        }

        if let Some(tp) = &args.trusted_proxies {
            cfg.trusted_proxies = tp.clone();
        }
        // Fail fast on malformed entries.
        jf_api::client_ip::TrustedProxies::parse(&cfg.trusted_proxies)
            .map_err(|e| anyhow::anyhow!("invalid trusted_proxies: {e}"))?;

        if cfg.web_dir.is_none() {
            let candidates = [
                PathBuf::from("crates/jf-web/dist"),
                PathBuf::from("web/dist"),
            ];
            for candidate in candidates {
                if candidate.join("index.html").is_file() {
                    cfg.web_dir = Some(candidate);
                    break;
                }
            }
        }

        Ok(cfg)
    }

    pub fn parsed_trusted_proxies(&self) -> anyhow::Result<jf_api::client_ip::TrustedProxies> {
        jf_api::client_ip::TrustedProxies::parse(&self.trusted_proxies)
            .map_err(|e| anyhow::anyhow!("invalid trusted_proxies: {e}"))
    }

    pub fn parsed_hwaccel(&self) -> HwAccel {
        HwAccel::parse(&self.hwaccel)
    }
}

fn load_toml(path: &Path) -> anyhow::Result<ServerConfig> {
    let raw = std::fs::read_to_string(path)?;
    Ok(toml::from_str(&raw)?)
}
