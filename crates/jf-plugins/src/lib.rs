//! The server's side of plugins: finding them on disk, keeping the registry in the database,
//! launching them in the sandbox, supervising their processes and calling them.

pub mod discovery;
pub mod host;
pub mod launch;
mod supervisor;
#[cfg(feature = "test-support")]
pub mod test_support;

pub use discovery::{discover, sync_registry, DiscoveredPlugin, PluginSource};
pub use host::{ActivePlugin, HostError, Launcher, PluginHost, RuntimeStatus, Timings};
