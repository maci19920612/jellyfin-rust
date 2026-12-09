//! The calling side of the protocol: send requests, match answers, forward notifications.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

use crate::codec::{read_message, write_message, CodecError};
use crate::protocol::*;

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ClientError {
    #[error("{0}")]
    Rpc(RpcError),
    #[error("request timed out")]
    Timeout,
    #[error("connection closed")]
    Closed,
    #[error("protocol error: {0}")]
    Protocol(String),
}

type Pending = oneshot::Sender<Result<Value, ClientError>>;
type Writer = Box<dyn AsyncWrite + Unpin + Send>;

struct Inner {
    next_id: AtomicI64,
    pending: Mutex<HashMap<Id, Pending>>,
    writer: tokio::sync::Mutex<Writer>,
    closed: AtomicBool,
}

impl Inner {
    fn close(&self, error: ClientError) {
        self.closed.store(true, Ordering::SeqCst);
        let pending: Vec<Pending> = self.pending.lock().unwrap().drain().map(|(_, tx)| tx).collect();
        for tx in pending {
            let _ = tx.send(Err(error.clone()));
        }
    }

    async fn write(&self, message: &Message) -> std::io::Result<()> {
        let mut writer = self.writer.lock().await;
        write_message(&mut *writer, message).await
    }
}

/// A connection to a peer that answers requests.
#[derive(Clone)]
pub struct RpcClient {
    inner: Arc<Inner>,
}

impl RpcClient {
    /// Starts reading answers from `reader`. Notifications from the peer go to
    /// `on_notification`. The returned task ends when the peer closes the connection or breaks
    /// the protocol; every pending request then fails.
    pub fn spawn<R, W>(
        reader: R,
        writer: W,
        on_notification: Arc<dyn Fn(String, Value) + Send + Sync>,
    ) -> (RpcClient, tokio::task::JoinHandle<()>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let inner = Arc::new(Inner {
            next_id: AtomicI64::new(1),
            pending: Mutex::new(HashMap::new()),
            writer: tokio::sync::Mutex::new(Box::new(writer)),
            closed: AtomicBool::new(false),
        });
        let task_inner = inner.clone();
        let handle = tokio::spawn(async move {
            let inner = task_inner;
            let mut reader = BufReader::new(reader);
            loop {
                match read_message(&mut reader).await {
                    Ok(Some(Message::Response { id, result })) => {
                        let tx = inner.pending.lock().unwrap().remove(&id);
                        if let Some(tx) = tx {
                            let _ = tx.send(result.map_err(ClientError::Rpc));
                        }
                    }
                    Ok(Some(Message::Notification { method, params })) => {
                        on_notification(method, params);
                    }
                    Ok(Some(Message::Request { id, method, .. })) => {
                        let answer = Message::Response {
                            id,
                            result: Err(RpcError::method_not_found(&method)),
                        };
                        if inner.write(&answer).await.is_err() {
                            inner.close(ClientError::Closed);
                            return;
                        }
                    }
                    Ok(None) | Err(CodecError::Io(_)) => {
                        inner.close(ClientError::Closed);
                        return;
                    }
                    Err(e) => {
                        inner.close(ClientError::Protocol(e.to_string()));
                        return;
                    }
                }
            }
        });
        (RpcClient { inner }, handle)
    }

    /// Sends a request and waits for its answer, at most `timeout` if given. On timeout the
    /// peer gets `$/cancelRequest`.
    pub async fn request<T: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
        timeout: Option<Duration>,
    ) -> Result<T, ClientError> {
        if self.is_closed() {
            return Err(ClientError::Closed);
        }
        let params = serde_json::to_value(params).map_err(|e| ClientError::Protocol(e.to_string()))?;
        let id = Id::Num(self.inner.next_id.fetch_add(1, Ordering::SeqCst));
        let (tx, rx) = oneshot::channel();
        self.inner.pending.lock().unwrap().insert(id.clone(), tx);
        if self.is_closed() {
            self.inner.pending.lock().unwrap().remove(&id);
            return Err(ClientError::Closed);
        }
        let message = Message::Request { id: id.clone(), method: method.to_owned(), params };
        if self.inner.write(&message).await.is_err() {
            self.inner.pending.lock().unwrap().remove(&id);
            self.inner.close(ClientError::Closed);
            return Err(ClientError::Closed);
        }
        let answer = match timeout {
            None => rx.await,
            Some(limit) => match tokio::time::timeout(limit, rx).await {
                Ok(answer) => answer,
                Err(_) => {
                    self.inner.pending.lock().unwrap().remove(&id);
                    let _ = self.notify(methods::CANCEL, json!({ "id": id })).await;
                    return Err(ClientError::Timeout);
                }
            },
        };
        let value = answer.unwrap_or(Err(ClientError::Closed))?;
        serde_json::from_value(value).map_err(|e| ClientError::Protocol(e.to_string()))
    }

    /// Sends a notification.
    pub async fn notify(&self, method: &str, params: impl Serialize) -> Result<(), ClientError> {
        let params = serde_json::to_value(params).map_err(|e| ClientError::Protocol(e.to_string()))?;
        let message = Message::Notification { method: method.to_owned(), params };
        self.inner.write(&message).await.map_err(|_| ClientError::Closed)
    }

    /// Whether the connection has ended.
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Writes raw bytes to the peer (for tests of malformed input).
    #[doc(hidden)]
    pub async fn write_raw(&self, bytes: &[u8]) -> std::io::Result<()> {
        let mut writer = self.inner.writer.lock().await;
        writer.write_all(bytes).await?;
        writer.flush().await
    }
}
