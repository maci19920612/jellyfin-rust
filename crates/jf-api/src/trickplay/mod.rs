//! Trickplay: sheets of video frames that clients show while seeking, as upstream Jellyfin
//! makes them.

pub mod settings;

pub use settings::{LibraryTrickplay, ProcessPriority, ScanBehavior, TrickplayOptions};
