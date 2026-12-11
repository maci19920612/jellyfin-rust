//! Everything a jellyfin-rust plugin and the server share: the protocol's message types, the
//! line-delimited JSON-RPC framing, the manifest and settings schema, a serve loop for plugins,
//! an RPC client for the server side, and a test harness.
//!
//! Licensed `MIT OR Apache-2.0` so plugins under any license can link it.

pub mod client;
pub mod codec;
pub mod manifest;
pub mod protocol;
pub mod serve;
pub mod settings;
pub mod testing;

pub use manifest::*;
pub use protocol::*;
pub use settings::*;
