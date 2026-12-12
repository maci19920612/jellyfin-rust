//! The plugin side: read requests from stdin, call the [`Plugin`], write answers to stdout.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::codec::{read_message, write_message, CodecError};
use crate::protocol::*;

/// Per-request context handed to plugin methods.
#[derive(Clone)]
pub struct Context {
    /// Cancelled when the server gives up on the request.
    pub cancel: CancellationToken,
    progress_token: Option<String>,
    out: mpsc::UnboundedSender<Message>,
}

impl Context {
    /// Reports a running task's progress (0 to 100). Does nothing outside `tasks.run`.
    pub fn report_progress(&self, percent: f64) {
        if let Some(token) = &self.progress_token {
            let _ = self.out.send(Message::Notification {
                method: methods::PROGRESS.into(),
                params: json!({ "token": token, "percent": percent }),
            });
        }
    }

    /// Sends a log line to the server (an alternative to writing to stderr).
    pub fn log(&self, level: &str, message: &str) {
        let _ = self.out.send(Message::Notification {
            method: methods::LOG.into(),
            params: json!({ "level": level, "message": message }),
        });
    }
}

/// A plugin. Implement the methods for the capabilities the manifest declares; the others answer
/// "method not found".
pub trait Plugin: Send + Sync + 'static {
    fn initialize(
        &self,
        params: InitializeParams,
        ctx: Context,
    ) -> impl Future<Output = Result<InitializeResult, RpcError>> + Send;

    fn configure(
        &self,
        params: ConfigureParams,
        ctx: Context,
    ) -> impl Future<Output = Result<(), RpcError>> + Send {
        let _ = (params, ctx);
        async { Ok(()) }
    }

    fn search(
        &self,
        params: SearchParams,
        ctx: Context,
    ) -> impl Future<Output = Result<Vec<RemoteSearchResult>, RpcError>> + Send {
        let _ = (params, ctx);
        async { Err(RpcError::method_not_found(methods::METADATA_SEARCH)) }
    }

    fn get_metadata(
        &self,
        params: GetParams,
        ctx: Context,
    ) -> impl Future<Output = Result<GetResult, RpcError>> + Send {
        let _ = (params, ctx);
        async { Err(RpcError::method_not_found(methods::METADATA_GET)) }
    }

    fn list_images(
        &self,
        params: ImagesParams,
        ctx: Context,
    ) -> impl Future<Output = Result<Vec<RemoteImage>, RpcError>> + Send {
        let _ = (params, ctx);
        async { Err(RpcError::method_not_found(methods::IMAGES_LIST)) }
    }

    fn list_episodes(
        &self,
        params: EpisodesParams,
        ctx: Context,
    ) -> impl Future<Output = Result<EpisodeListResult, RpcError>> + Send {
        let _ = (params, ctx);
        async { Err(RpcError::method_not_found(methods::EPISODES_LIST)) }
    }

    fn run_task(
        &self,
        params: TaskRunParams,
        ctx: Context,
    ) -> impl Future<Output = Result<TaskRunResult, RpcError>> + Send {
        let _ = (params, ctx);
        async { Err(RpcError::method_not_found(methods::TASKS_RUN)) }
    }

    /// `segments.get`: the item's segments; an empty list when the plugin knows none.
    fn get_segments(
        &self,
        params: SegmentsParams,
        ctx: Context,
    ) -> impl Future<Output = Result<SegmentsResult, RpcError>> + Send {
        let _ = (params, ctx);
        async { Err(RpcError::method_not_found(methods::SEGMENTS_GET)) }
    }

    fn shutdown(&self) -> impl Future<Output = Result<(), RpcError>> + Send {
        async { Ok(()) }
    }
}

/// Serves `plugin` on stdin and stdout until the server sends `exit` or closes stdin.
pub async fn serve<P: Plugin>(plugin: P) -> std::io::Result<()> {
    serve_on(Arc::new(plugin), tokio::io::stdin(), tokio::io::stdout()).await
}

/// Serves `plugin` on any reader and writer (used by [`serve`] and the test harness).
pub async fn serve_on<P, R, W>(plugin: Arc<P>, reader: R, writer: W) -> std::io::Result<()>
where
    P: Plugin,
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, mut out_rx) = mpsc::unbounded_channel::<Message>();
    let writer_task = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(msg) = out_rx.recv().await {
            write_message(&mut writer, &msg).await?;
        }
        Ok::<_, std::io::Error>(())
    });

    let tokens: Arc<Mutex<HashMap<Id, CancellationToken>>> = Arc::default();
    let mut requests = JoinSet::new();
    let mut reader = BufReader::new(reader);
    let result = loop {
        let message = match read_message(&mut reader).await {
            Ok(Some(m)) => m,
            Ok(None) => break Ok(()),
            Err(CodecError::Io(e)) => break Err(e),
            Err(e @ (CodecError::Malformed(_) | CodecError::TooLarge)) => {
                let _ = out.send(Message::Response {
                    id: Id::Null,
                    result: Err(RpcError::new(error_codes::PARSE_ERROR, e.to_string())),
                });
                continue;
            }
        };
        match message {
            Message::Request { id, method, params } => {
                let token = CancellationToken::new();
                tokens.lock().unwrap().insert(id.clone(), token.clone());
                let progress_token = (method == methods::TASKS_RUN)
                    .then(|| params.get("progressToken").and_then(Value::as_str).map(str::to_owned))
                    .flatten();
                let ctx = Context { cancel: token.clone(), progress_token, out: out.clone() };
                let plugin = plugin.clone();
                let out = out.clone();
                let tokens = tokens.clone();
                requests.spawn(async move {
                    let result = tokio::select! {
                        biased;
                        r = dispatch(&*plugin, &method, params, ctx) => r,
                        _ = token.cancelled() => Err(RpcError::cancelled()),
                    };
                    tokens.lock().unwrap().remove(&id);
                    let _ = out.send(Message::Response { id, result });
                });
            }
            Message::Notification { method, params } => {
                if method == methods::EXIT {
                    // Stop now: cancel what is still running; answers already computed (and the
                    // "cancelled" answers) are still written below.
                    for token in tokens.lock().unwrap().values() {
                        token.cancel();
                    }
                    break Ok(());
                }
                if method == methods::CANCEL
                    && let Ok(p) = serde_json::from_value::<CancelParams>(params)
                    && let Some(token) = tokens.lock().unwrap().get(&p.id)
                {
                    token.cancel();
                }
            }
            Message::Response { .. } => {}
        }
        while requests.try_join_next().is_some() {}
    };
    if result.is_err() {
        // Reading failed: nobody is listening any more.
        requests.abort_all();
    }
    // At the end of input (and after `exit`), finish the requests in flight, so a plugin driven
    // by `printf '...' | ./plugin` answers everything it was asked.
    while requests.join_next().await.is_some() {}
    drop(out);
    let written = writer_task.await.unwrap_or(Ok(()));
    result.and(written)
}

async fn dispatch<P: Plugin>(
    plugin: &P,
    method: &str,
    params: Value,
    ctx: Context,
) -> Result<Value, RpcError> {
    match method {
        methods::INITIALIZE => answer(plugin.initialize(parse(params)?, ctx).await),
        methods::CONFIGURE => answer(plugin.configure(parse(params)?, ctx).await),
        methods::SHUTDOWN => answer(plugin.shutdown().await),
        methods::METADATA_SEARCH => answer(plugin.search(parse(params)?, ctx).await),
        methods::METADATA_GET => answer(plugin.get_metadata(parse(params)?, ctx).await),
        methods::IMAGES_LIST => answer(plugin.list_images(parse(params)?, ctx).await),
        methods::EPISODES_LIST => answer(plugin.list_episodes(parse(params)?, ctx).await),
        methods::TASKS_RUN => answer(plugin.run_task(parse(params)?, ctx).await),
        methods::SEGMENTS_GET => answer(plugin.get_segments(parse(params)?, ctx).await),
        other => Err(RpcError::method_not_found(other)),
    }
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    let params = if params.is_null() { json!({}) } else { params };
    serde_json::from_value(params).map_err(|e| RpcError::invalid_params(e.to_string()))
}

fn answer<T: Serialize>(result: Result<T, RpcError>) -> Result<Value, RpcError> {
    result.and_then(|v| serde_json::to_value(v).map_err(|e| RpcError::internal(e.to_string())))
}
