pub mod dlna;
pub mod images;
pub mod items;
pub mod library;
pub mod livetv;
pub mod livetv_proxy;
pub mod metadata;
pub mod persons;
pub mod playback;
pub mod plugins;
pub mod remote;
pub mod sessions;
pub mod shows;
pub mod startup;
pub mod system;
pub mod tasks;
pub mod trickplay;
pub mod users;

use axum::Router;

use crate::state::AppState;
use crate::{syncplay, ws};

pub fn router() -> Router<AppState> {
    let router = Router::new()
        .merge(system::routes())
        .merge(startup::routes())
        .merge(users::routes())
        .merge(library::routes())
        .merge(items::routes())
        .merge(persons::routes())
        .merge(shows::routes())
        .merge(images::routes())
        .merge(playback::routes())
        .merge(sessions::routes())
        .merge(metadata::routes())
        .merge(remote::routes())
        .merge(tasks::routes())
        .merge(ws::routes())
        .merge(syncplay::routes())
        .merge(livetv::routes())
        .merge(dlna::routes())
        .merge(plugins::routes())
        .merge(trickplay::routes());
    // The Swagger UI and the OpenAPI spec are served by debug builds only.
    #[cfg(debug_assertions)]
    let router = router.merge(crate::openapi::routes());
    router
}
