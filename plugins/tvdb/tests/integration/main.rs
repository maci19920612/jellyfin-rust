//! The integration tests of the TheTVDB plugin, linked as one binary. Run one area with
//! `cargo test -p jellyfin-rust-plugin-tvdb --test integration <module>::`. A new file has to be
//! listed here. `../serve_fake.rs` stays a target of its own: it is started by hand.

#[path = "../support/mod.rs"]
mod support;

mod client;
mod e2e;
mod episodes;
mod images;
mod manifest;
mod missing;
mod people;
mod series;
mod tasks;
