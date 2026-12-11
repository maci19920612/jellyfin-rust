//! Drive a plugin in-process, without starting a server, for plugin unit tests.

use std::sync::Arc;

use serde_json::Value;
use tokio::sync::mpsc;

use crate::client::RpcClient;
use crate::serve::{serve_on, Plugin};

/// A plugin running in this process, connected through in-memory pipes.
pub struct Harness {
    pub client: RpcClient,
    /// Notifications the plugin sent, such as `$/progress`.
    pub notifications: mpsc::UnboundedReceiver<(String, Value)>,
}

/// Starts `plugin` on in-memory pipes. Needs a tokio runtime.
pub fn harness<P: Plugin>(plugin: P) -> Harness {
    let (client_io, plugin_io) = tokio::io::duplex(1 << 20);
    let (plugin_read, plugin_write) = tokio::io::split(plugin_io);
    tokio::spawn(serve_on(Arc::new(plugin), plugin_read, plugin_write));
    let (client_read, client_write) = tokio::io::split(client_io);
    let (tx, notifications) = mpsc::unbounded_channel();
    let (client, _reader) = RpcClient::spawn(
        client_read,
        client_write,
        Arc::new(move |method, params| {
            let _ = tx.send((method, params));
        }),
    );
    Harness { client, notifications }
}
