//! The media worker on its own, for tests. In production the server binary is the worker
//! (`jf-server __media-worker`); both run [`jf_media::worker::worker_main`].

fn main() {
    std::process::exit(jf_media::worker::worker_main());
}
