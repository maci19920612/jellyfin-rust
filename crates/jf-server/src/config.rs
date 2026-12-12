use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use jf_media::{HwAccel, TranscodeLimits};
use serde::{Deserialize, Serialize};
use tracing::error;

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Parser)]
#[command(name = "jf-server", about = "Jellyfin Media Server in Rust")]
pub struct CliArgs {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Path to optional TOML config file
    #[arg(long, env = "JF_CONFIG", global = true)]
    pub config: Option<PathBuf>,

    /// Bind host address
    #[arg(long, env = "JF_HOST")]
    pub host: Option<String>,

    /// Bind TCP port
    #[arg(long, env = "JF_PORT")]
    pub port: Option<u16>,

    /// Directory for database, images, plugins, and transcode cache (app_data)
    #[arg(long, env = "JF_DATA_DIR", global = true)]
    pub data_dir: Option<PathBuf>,

    /// Root directory for user media volumes (only read, except that deleting an item deletes its files)
    #[arg(long, env = "JF_MEDIA_DIR", global = true)]
    pub media_dir: Option<PathBuf>,

    /// Directory containing compiled Rust WASM web frontend (dist/)
    #[arg(long, env = "JF_WEB_DIR")]
    pub web_dir: Option<PathBuf>,

    /// Read-only directory of plugins shipped with the server [default: <exe dir>/plugins]
    #[arg(long, env = "JF_BUNDLED_PLUGINS_DIR")]
    pub bundled_plugins_dir: Option<PathBuf>,

    /// Hardware transcoding backend: none, videotoolbox, vaapi, qsv, nvenc
    #[arg(long, env = "JF_HWACCEL")]
    pub hwaccel: Option<String>,

    /// GPU for hardware transcoding: a DRM render node for vaapi and qsv (such as
    /// /dev/dri/renderD129 or /dev/dri/by-path/pci-0000:00:02.0-render), a CUDA device index
    /// for nvenc. Default: the backend's first device
    #[arg(long, env = "JF_HWACCEL_DEVICE")]
    pub hwaccel_device: Option<String>,

    /// Optional TMDB API key for online metadata fetching
    #[arg(long, env = "JF_TMDB_API_KEY")]
    pub tmdb_api_key: Option<String>,

    /// Enable DLNA SSDP UDP responder on port 1900
    #[arg(long, env = "JF_ENABLE_DLNA")]
    pub enable_dlna: bool,

    /// Comma-separated IPs/CIDRs of reverse proxies whose X-Forwarded-For is trusted (loopback always is)
    #[arg(long, env = "JF_TRUSTED_PROXIES")]
    pub trusted_proxies: Option<String>,

    /// Most video transcodes (HLS, and fMP4 that encodes the video) one user may run at once
    #[arg(long, env = "JF_MAX_TRANSCODES_PER_USER")]
    pub max_transcodes_per_user: Option<usize>,

    /// Most video transcodes the server runs at once
    #[arg(long, env = "JF_MAX_TRANSCODES")]
    pub max_transcodes: Option<usize>,

    /// Most fMP4 remuxes (video copied, audio converted) one user may run at once
    #[arg(long, env = "JF_MAX_REMUXES_PER_USER")]
    pub max_remuxes_per_user: Option<usize>,

    /// Most fMP4 remuxes the server runs at once
    #[arg(long, env = "JF_MAX_REMUXES")]
    pub max_remuxes: Option<usize>,

    /// Seconds an HLS session may go without segment requests before it is stopped and deleted
    #[arg(long, env = "JF_TRANSCODE_IDLE_SECS")]
    pub transcode_idle_secs: Option<u64>,

    /// Most GiB the transcode directory may hold
    #[arg(long, env = "JF_MAX_TRANSCODE_DIR_GB")]
    pub max_transcode_dir_gb: Option<u64>,

    /// Where FFmpeg decoding runs: process (a worker process per job) or in-process
    #[arg(long, env = "JF_MEDIA_ISOLATION", value_enum)]
    pub media_isolation: Option<MediaIsolation>,
}

/// What to do instead of serving.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Import users, watch state, libraries, playlists, collections, access rules, metadata and
    /// artwork from an upstream Jellyfin 10.11 (or newer) data folder. Run it while jellyfin-rust
    /// is stopped; upstream is only read.
    ImportJellyfin(ImportArgs),
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    /// Upstream Jellyfin's data folder: the one holding data/jellyfin.db and root/default/
    #[arg(long)]
    pub from: PathBuf,

    /// Upstream's metadata folder, when it is not <from>/metadata
    #[arg(long)]
    pub metadata_dir: Option<PathBuf>,

    /// Rewrite an upstream path prefix, such as /media=/srv/media or D:\Media=/srv/media
    /// (repeatable; the longest matching prefix wins)
    #[arg(long = "map-path", value_name = "FROM=TO")]
    pub map_path: Vec<jf_import::PathMap>,

    /// Skip metadata, locks and artwork
    #[arg(long)]
    pub no_metadata: bool,

    /// Report what would be imported without writing anything
    #[arg(long)]
    pub dry_run: bool,
}

/// Where probing, thumbnails, image resizing, subtitle extraction and transcoding run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MediaIsolation {
    /// A fresh worker process per job, so a decoder crash or exploit stays out of the server.
    #[default]
    Process,
    /// Inside the server process.
    InProcess,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub media_dir: PathBuf,
    pub web_dir: Option<PathBuf>,
    /// Read-only plugins shipped with the server; `None` for `<exe dir>/plugins`.
    pub bundled_plugins_dir: Option<PathBuf>,
    pub hwaccel: String,
    /// The GPU hardware transcodes use; `None` for the backend's first device.
    pub hwaccel_device: Option<String>,
    pub tmdb_api_key: Option<String>,
    pub enable_dlna: bool,
    /// Comma-separated IPs/CIDRs of trusted reverse proxies.
    pub trusted_proxies: String,
    /// Most video transcodes one user may run at once.
    pub max_transcodes_per_user: usize,
    /// Most video transcodes the server runs at once.
    pub max_transcodes: usize,
    /// Most fMP4 remuxes one user may run at once.
    pub max_remuxes_per_user: usize,
    /// Most fMP4 remuxes the server runs at once.
    pub max_remuxes: usize,
    /// Seconds an HLS session may go without segment requests before it is stopped and deleted.
    pub transcode_idle_secs: u64,
    /// Most GiB the transcode directory may hold.
    pub max_transcode_dir_gb: u64,
    /// Where FFmpeg decoding runs.
    pub media_isolation: MediaIsolation,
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
            bundled_plugins_dir: None,
            hwaccel: "none".to_string(),
            hwaccel_device: None,
            tmdb_api_key: None,
            enable_dlna: false,
            trusted_proxies: String::new(),
            max_transcodes_per_user: TranscodeLimits::default().per_user,
            max_transcodes: TranscodeLimits::default().global,
            max_remuxes_per_user: TranscodeLimits::default().remux_per_user,
            max_remuxes: TranscodeLimits::default().remux_global,
            transcode_idle_secs: TranscodeLimits::default().idle_timeout.as_secs(),
            max_transcode_dir_gb: TranscodeLimits::default().max_dir_bytes / GIB,
            media_isolation: MediaIsolation::default(),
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
        if let Some(dir) = &args.bundled_plugins_dir {
            cfg.bundled_plugins_dir = Some(dir.clone());
        }
        if let Some(hw) = &args.hwaccel {
            cfg.hwaccel = hw.clone();
        }
        if let Some(device) = &args.hwaccel_device {
            cfg.hwaccel_device = Some(device.clone());
        }
        // An empty JF_HWACCEL_DEVICE, as docker-compose passes when it is unset, means none.
        cfg.hwaccel_device = cfg
            .hwaccel_device
            .map(|device| device.trim().to_string())
            .filter(|device| !device.is_empty());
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

        if let Some(n) = args.max_transcodes_per_user {
            cfg.max_transcodes_per_user = n;
        }
        if let Some(n) = args.max_transcodes {
            cfg.max_transcodes = n;
        }
        if cfg.max_transcodes_per_user == 0 || cfg.max_transcodes == 0 {
            anyhow::bail!("max_transcodes_per_user and max_transcodes must be at least 1");
        }
        if let Some(n) = args.max_remuxes_per_user {
            cfg.max_remuxes_per_user = n;
        }
        if let Some(n) = args.max_remuxes {
            cfg.max_remuxes = n;
        }
        if cfg.max_remuxes_per_user == 0 || cfg.max_remuxes == 0 {
            anyhow::bail!("max_remuxes_per_user and max_remuxes must be at least 1");
        }
        if let Some(n) = args.transcode_idle_secs {
            cfg.transcode_idle_secs = n;
        }
        if let Some(n) = args.max_transcode_dir_gb {
            cfg.max_transcode_dir_gb = n;
        }
        if cfg.transcode_idle_secs == 0 || cfg.max_transcode_dir_gb == 0 {
            anyhow::bail!("transcode_idle_secs and max_transcode_dir_gb must be at least 1");
        }
        if let Some(mode) = args.media_isolation {
            cfg.media_isolation = mode;
        }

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

    /// The bundled plugins folder: the setting, or `<exe dir>/plugins` when that exists.
    pub fn bundled_plugins_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.bundled_plugins_dir {
            return Some(dir.clone());
        }
        let exe_plugins = std::env::current_exe().ok()?.parent()?.join("plugins");
        exe_plugins.is_dir().then_some(exe_plugins)
    }

    /// The configured hardware backend. A name it does not know is logged and means none.
    pub fn parsed_hwaccel(&self) -> HwAccel {
        self.hwaccel.parse().unwrap_or_else(|e| {
            error!("{e}: every transcode will encode with libx264 on the CPU");
            HwAccel::None
        })
    }

    pub fn transcode_limits(&self) -> TranscodeLimits {
        TranscodeLimits {
            per_user: self.max_transcodes_per_user,
            global: self.max_transcodes,
            remux_per_user: self.max_remuxes_per_user,
            remux_global: self.max_remuxes,
            idle_timeout: Duration::from_secs(self.transcode_idle_secs),
            max_dir_bytes: self.max_transcode_dir_gb.saturating_mul(GIB),
            ..TranscodeLimits::default()
        }
    }
}

/// Refuses a media dir that is the data dir: media files are served from the one, and the other
/// holds the database. Run once the data dir exists. Either may lie inside the other.
pub fn check_media_and_data_dirs(media_dir: &Path, data_dir: &Path) -> anyhow::Result<()> {
    let (media, data) = (std::fs::canonicalize(media_dir), std::fs::canonicalize(data_dir));
    if let (Ok(media), Ok(data)) = (media, data)
        && media == data
    {
        anyhow::bail!(
            "--media-dir and --data-dir must be different directories, but both are {}",
            media.display()
        );
    }
    Ok(())
}

fn load_toml(path: &Path) -> anyhow::Result<ServerConfig> {
    let raw = std::fs::read_to_string(path)?;
    Ok(toml::from_str(&raw)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(args: &[&str]) -> ServerConfig {
        let args = CliArgs::try_parse_from([&["jf-server"][..], args].concat()).unwrap();
        ServerConfig::load(&args).unwrap()
    }

    #[test]
    fn hwaccel_device_comes_from_the_command_line_or_the_config_file() {
        assert_eq!(ServerConfig::default().hwaccel_device, None);
        let cfg = load(&[
            "--hwaccel",
            "vaapi",
            "--hwaccel-device",
            "/dev/dri/by-path/pci-0000:00:02.0-render",
        ]);
        assert_eq!(cfg.parsed_hwaccel(), HwAccel::Vaapi);
        assert_eq!(
            cfg.hwaccel_device.as_deref(),
            Some("/dev/dri/by-path/pci-0000:00:02.0-render")
        );
        // Empty, as docker-compose passes an unset variable, means the default device.
        assert_eq!(load(&["--hwaccel-device", " "]).hwaccel_device, None);

        let cfg: ServerConfig =
            toml::from_str("hwaccel = \"qsv\"\nhwaccel_device = \"/dev/dri/renderD129\"").unwrap();
        assert_eq!(cfg.parsed_hwaccel(), HwAccel::Qsv);
        assert_eq!(cfg.hwaccel_device.as_deref(), Some("/dev/dri/renderD129"));
    }

    #[test]
    fn an_unknown_hwaccel_means_none() {
        assert_eq!(load(&["--hwaccel", "vappi"]).parsed_hwaccel(), HwAccel::None);
        assert_eq!(load(&["--hwaccel", "NVENC"]).parsed_hwaccel(), HwAccel::Nvenc);
    }

    #[test]
    fn bundled_plugins_dir_comes_from_the_flag_or_the_executable_folder() {
        let args = CliArgs::try_parse_from(["jf-server", "--bundled-plugins-dir", "/opt/plugins"]).unwrap();
        let cfg = ServerConfig::load(&args).unwrap();
        assert_eq!(cfg.bundled_plugins_dir(), Some(PathBuf::from("/opt/plugins")));

        let cfg: ServerConfig = toml::from_str("bundled_plugins_dir = \"/srv/plugins\"").unwrap();
        assert_eq!(cfg.bundled_plugins_dir(), Some(PathBuf::from("/srv/plugins")));

        // Without a setting: `<exe dir>/plugins`, only when it exists.
        let default = ServerConfig::default().bundled_plugins_dir();
        let exe_plugins = std::env::current_exe().unwrap().parent().unwrap().join("plugins");
        assert_eq!(default, exe_plugins.is_dir().then_some(exe_plugins));
    }

    #[test]
    fn media_isolation_defaults_to_process_and_parses_both_modes() {
        assert_eq!(ServerConfig::default().media_isolation, MediaIsolation::Process);

        let args =
            CliArgs::try_parse_from(["jf-server", "--media-isolation", "in-process"]).unwrap();
        assert_eq!(args.media_isolation, Some(MediaIsolation::InProcess));
        assert!(CliArgs::try_parse_from(["jf-server", "--media-isolation", "none"]).is_err());

        let cfg: ServerConfig = toml::from_str("media_isolation = \"in-process\"").unwrap();
        assert_eq!(cfg.media_isolation, MediaIsolation::InProcess);
        let cfg: ServerConfig = toml::from_str("media_isolation = \"process\"").unwrap();
        assert_eq!(cfg.media_isolation, MediaIsolation::Process);
        assert!(toml::from_str::<ServerConfig>("media_isolation = \"sandbox\"").is_err());
    }

    #[test]
    fn remux_limits_come_from_the_command_line_or_the_config_file() {
        let defaults = TranscodeLimits::default();
        let limits = ServerConfig::default().transcode_limits();
        assert_eq!(
            (limits.remux_per_user, limits.remux_global),
            (defaults.remux_per_user, defaults.remux_global)
        );
        let limits = load(&["--max-remuxes-per-user", "8", "--max-remuxes", "20"]).transcode_limits();
        assert_eq!((limits.remux_per_user, limits.remux_global), (8, 20));
        let cfg: ServerConfig = toml::from_str("max_remuxes_per_user = 2\nmax_remuxes = 5").unwrap();
        let limits = cfg.transcode_limits();
        assert_eq!((limits.remux_per_user, limits.remux_global), (2, 5));
        // Like the transcode limits, 0 aborts startup.
        for args in [["--max-remuxes-per-user", "0"], ["--max-remuxes", "0"]] {
            let args = CliArgs::try_parse_from([&["jf-server"][..], &args[..]].concat()).unwrap();
            assert!(ServerConfig::load(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn parses_import_subcommand() {
        let args = CliArgs::try_parse_from([
            "jf-server",
            "import-jellyfin",
            "--from",
            "/x",
            "--map-path",
            "/a=/b",
            "--map-path",
            "/c=/d",
            "--dry-run",
            "--data-dir",
            "/data",
        ])
        .unwrap();
        assert_eq!(args.data_dir.as_deref(), Some(Path::new("/data")));
        let Some(Command::ImportJellyfin(import)) = args.command else {
            panic!("expected import-jellyfin");
        };
        assert_eq!(import.from, PathBuf::from("/x"));
        assert_eq!(import.map_path.len(), 2);
        assert_eq!(import.map_path[1].from, "/c");
        assert_eq!(import.map_path[1].to, "/d");
        assert!(import.dry_run);
        assert!(!import.no_metadata);
        assert_eq!(import.metadata_dir, None);
        assert!(
            CliArgs::try_parse_from(["jf-server", "import-jellyfin", "--from", "/x", "--map-path", "nope"])
                .is_err()
        );
    }

    #[test]
    fn plain_invocation_has_no_subcommand() {
        let args = CliArgs::try_parse_from(["jf-server", "--port", "8097"]).unwrap();
        assert!(args.command.is_none());
        assert_eq!(args.port, Some(8097));
    }

    #[test]
    fn media_dir_must_not_be_the_data_dir() {
        let base = std::env::temp_dir().join(format!("jf-dirs-{}", jf_db::new_id()));
        let data = base.join("app_data");
        std::fs::create_dir_all(data.join("media")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&data, base.join("data-link")).unwrap();

        let err = check_media_and_data_dirs(&data, &data).unwrap_err().to_string();
        assert!(err.contains("--media-dir") && err.contains("--data-dir"), "{err}");
        #[cfg(unix)]
        assert!(check_media_and_data_dirs(&base.join("data-link"), &data).is_err());
        // Either may lie inside the other, and a media dir that doesn't exist yet is fine.
        assert!(check_media_and_data_dirs(&data.join("media"), &data).is_ok());
        assert!(check_media_and_data_dirs(&base, &data).is_ok());
        assert!(check_media_and_data_dirs(&base.join("missing"), &data).is_ok());

        let _ = std::fs::remove_dir_all(&base);
    }
}
