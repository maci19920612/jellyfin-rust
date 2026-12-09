//! The server's side of plugins: finding them on disk, keeping the registry in the database,
//! launching them in the sandbox, supervising their processes and calling them.

pub mod discovery;
pub mod launch;

pub use discovery::{discover, sync_registry, DiscoveredPlugin, PluginSource};
