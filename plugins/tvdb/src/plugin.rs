//! The plugin: settings, readiness, and the protocol methods.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use jf_plugin_sdk::serve::{Context, Plugin};
use jf_plugin_sdk::*;
use serde_json::json;

use crate::cache::Cache;
use crate::client::{TvdbClient, TvdbError};
use crate::settings::Settings;
use crate::tvdb::Tvdb;

/// What the plugin works with once it has an API key.
pub struct Runtime {
    pub settings: Settings,
    pub tvdb: Tvdb,
    pub language: String,
    pub country: String,
    pub data_dir: PathBuf,
}

impl Runtime {
    pub fn new(settings: Settings, language: String, country: String, data_dir: PathBuf, http: reqwest::Client) -> Self {
        let client = TvdbClient::new(settings.api_base_url.clone(), settings.api_key.clone(), settings.pin(), http);
        let cache = Cache::new(data_dir.clone());
        let tvdb = Tvdb::new(
            client,
            cache,
            Duration::from_secs(settings.cache_duration_in_hours * 3600),
            Duration::from_secs(settings.cache_duration_in_days * 86400),
        );
        Runtime { settings, tvdb, language, country, data_dir }
    }
}

fn not_found_is_empty<T: Default>(e: TvdbError) -> Result<T, TvdbError> {
    if e == TvdbError::NotFound { Ok(T::default()) } else { Err(e) }
}

#[derive(Default)]
pub struct TvdbPlugin {
    runtime: RwLock<Option<Arc<Runtime>>>,
}

impl TvdbPlugin {
    /// The runtime, or "not configured" while there is no API key.
    pub fn runtime(&self) -> Result<Arc<Runtime>, RpcError> {
        self.runtime.read().unwrap().clone().ok_or_else(|| TvdbError::NotConfigured.to_rpc())
    }
}

impl Plugin for TvdbPlugin {
    async fn initialize(&self, params: InitializeParams, _ctx: Context) -> Result<InitializeResult, RpcError> {
        let settings = Settings::from_value(&params.settings);
        let capabilities = vec![Capability::Metadata, Capability::Images, Capability::EpisodeList, Capability::Tasks];
        if settings.api_key.is_empty() {
            *self.runtime.write().unwrap() = None;
            return Ok(InitializeResult {
                protocol_version: PROTOCOL_VERSION,
                capabilities,
                ready: false,
                message: Some(TvdbError::NotConfigured.to_string()),
            });
        }
        let data_dir = if params.data_dir.is_empty() {
            std::env::var_os("JF_PLUGIN_DATA_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
        } else {
            PathBuf::from(&params.data_dir)
        };
        let language = if params.metadata_language.is_empty() { "en".into() } else { params.metadata_language };
        let runtime = Runtime::new(settings, language, params.metadata_country, data_dir, TvdbClient::http_client());
        *self.runtime.write().unwrap() = Some(Arc::new(runtime));
        Ok(InitializeResult { protocol_version: PROTOCOL_VERSION, capabilities, ready: true, message: None })
    }

    /// Checks a new API key (and PIN) by logging in with it. A key TheTVDB refuses is rejected;
    /// when TheTVDB cannot be reached the settings are accepted.
    async fn configure(&self, params: ConfigureParams, _ctx: Context) -> Result<(), RpcError> {
        let settings = Settings::from_value(&params.settings);
        if settings.api_key.is_empty() {
            return Ok(());
        }
        let client = TvdbClient::new(settings.api_base_url.clone(), settings.api_key.clone(), settings.pin(), TvdbClient::http_client());
        match client.check_key().await {
            Err(TvdbError::InvalidKey) => {
                let mut error = RpcError::invalid_params("invalid settings".into());
                error.data = Some(json!({ "fields": { "apiKey": "TheTVDB rejected this API key (or the subscriber PIN)" } }));
                Err(error)
            }
            _ => Ok(()),
        }
    }

    async fn search(&self, params: SearchParams, _ctx: Context) -> Result<Vec<RemoteSearchResult>, RpcError> {
        let rt = self.runtime()?;
        let found = match params.kind {
            ItemKind::Series => crate::series::search(&rt, &params).await,
            ItemKind::Movie => crate::movie::search(&rt, &params).await,
            ItemKind::Person => crate::person::search(&rt, &params).await,
            _ => Ok(Vec::new()),
        };
        found.or_else(not_found_is_empty).map_err(|e| e.to_rpc())
    }

    async fn run_task(&self, params: TaskRunParams, ctx: Context) -> Result<TaskRunResult, RpcError> {
        let rt = self.runtime()?;
        crate::tasks::run(&rt, &params, &ctx).await
    }

    async fn list_episodes(&self, params: EpisodesParams, _ctx: Context) -> Result<EpisodeListResult, RpcError> {
        let rt = self.runtime()?;
        crate::missing::list(&rt, &params).await.or_else(not_found_is_empty).map_err(|e| e.to_rpc())
    }

    async fn list_images(&self, params: ImagesParams, _ctx: Context) -> Result<Vec<RemoteImage>, RpcError> {
        let rt = self.runtime()?;
        crate::images::list(&rt, &params).await.or_else(not_found_is_empty).map_err(|e| e.to_rpc())
    }

    async fn get_metadata(&self, params: GetParams, _ctx: Context) -> Result<GetResult, RpcError> {
        let rt = self.runtime()?;
        let item = match params.kind {
            ItemKind::Series => crate::series::metadata(&rt, &params.lookup).await,
            ItemKind::Season => crate::season::metadata(&rt, &params.lookup).await,
            ItemKind::Episode => crate::episode::metadata(&rt, &params.lookup).await,
            ItemKind::Movie => crate::movie::metadata(&rt, &params.lookup).await,
            ItemKind::Person => crate::person::metadata(&rt, &params.lookup).await,
            _ => Ok(None),
        };
        let item = match item {
            Ok(item) => item,
            Err(TvdbError::NotFound) => None,
            Err(e) => return Err(e.to_rpc()),
        };
        Ok(GetResult { item })
    }
}
