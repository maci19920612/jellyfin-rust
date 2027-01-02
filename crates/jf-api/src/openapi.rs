//! OpenAPI description of the HTTP API, and the Swagger UI that shows it.
//!
//! Every route handler carries a `#[utoipa::path]` attribute; [`ApiDoc`] lists them.
//! Debug builds serve the spec at `/api-docs/openapi.json` and the UI at `/swagger`
//! (see [`routes`]); release builds serve neither. The `openapi_covers_router` test checks
//! that every route the routers register is described here, and nothing else.

use utoipa::openapi::security::{ApiKey, ApiKeyValue, SecurityScheme};
use utoipa::{Modify, OpenApi};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Jellyfin Rust",
        description = "Jellyfin-compatible API. Sign in with `POST /Users/AuthenticateByName`, then \
                       press Authorize and paste the `AccessToken` as `token`."
    ),
    modifiers(&SecuritySchemes),
    paths(
        crate::routes::dlna::profile_infos,
        crate::routes::dlna::device_description,
        crate::routes::dlna::content_directory_scpd,
        crate::routes::dlna::content_directory_control,
        crate::routes::images::get_image,
        crate::routes::metadata::delete_item_image,
        crate::routes::images::get_image_indexed,
        crate::routes::images::get_cast_image,
        crate::routes::images::create_image_token,
        crate::routes::items::query_items,
        crate::routes::items::query_items_for_user,
        crate::routes::items::latest_items,
        crate::routes::items::latest_items_for_user,
        crate::routes::items::resume_items,
        crate::routes::items::resume_items_for_user,
        crate::routes::items::item_counts,
        crate::routes::items::item_filters,
        crate::routes::items::item_filters_doc_alias_1,
        crate::routes::items::search_hints,
        crate::routes::items::list_genres,
        crate::routes::items::list_genres_doc_alias_1,
        crate::routes::items::list_studios,
        crate::routes::items::list_years,
        crate::routes::items::list_artists,
        crate::routes::items::list_artists_doc_alias_1,
        crate::routes::items::media_segments,
        crate::routes::items::set_media_segments,
        crate::routes::items::item_lyrics,
        crate::routes::items::create_playlist,
        crate::routes::items::get_playlist_items,
        crate::routes::items::add_playlist_items,
        crate::routes::items::create_collection,
        crate::routes::items::add_collection_items,
        crate::routes::items::get_item,
        crate::routes::metadata::update_item_metadata,
        crate::routes::items::delete_item,
        crate::routes::items::similar_items,
        crate::routes::items::get_item_for_user,
        crate::routes::library::list_virtual_folders,
        crate::routes::library::add_virtual_folder,
        crate::routes::library::remove_virtual_folder,
        crate::routes::library::add_media_path,
        crate::routes::library::remove_media_path,
        crate::routes::library::rename_virtual_folder,
        crate::routes::library::update_library_options,
        crate::routes::library::available_options,
        crate::routes::library::refresh_library_metadata,
        crate::routes::library::user_views,
        crate::routes::library::user_views_doc_alias_1,
        crate::routes::library::refresh_library,
        crate::routes::library::user_views_for_user,
        crate::routes::livetv::live_tv_info,
        crate::routes::livetv::list_tuners,
        crate::routes::livetv::add_tuner,
        crate::routes::livetv::delete_tuner,
        crate::routes::livetv::add_epg_provider,
        crate::routes::livetv::list_channels,
        crate::routes::livetv::get_channel,
        crate::routes::livetv_proxy::stream_channel,
        crate::routes::livetv::list_programs,
        crate::routes::livetv::list_programs_post,
        crate::routes::livetv::list_timers,
        crate::routes::livetv::create_timer,
        crate::routes::livetv::delete_timer,
        crate::routes::livetv::list_recordings,
        crate::routes::metadata::refresh_item,
        crate::routes::metadata::metadata_editor,
        crate::routes::metadata::set_item_image_url,
        crate::routes::persons::list_persons,
        crate::routes::persons::get_person_by_name,
        crate::routes::playback::playback_info,
        crate::routes::playback::playback_info_post,
        crate::routes::playback::create_stream_token,
        crate::routes::playback::stream_video,
        crate::routes::playback::stream_video_ext,
        crate::routes::playback::transcode_fmp4,
        crate::routes::playback::stream_progress,
        crate::routes::playback::hls_master_playlist,
        crate::routes::playback::hls_file,
        crate::routes::playback::bitrate_test,
        crate::routes::playback::stop_active_encoding,
        crate::routes::playback::transcode_limits,
        crate::routes::playback::get_subtitle,
        crate::routes::playback::stream_audio,
        crate::routes::playback::stream_audio_doc_alias_1,
        crate::routes::playback::stream_audio_ext,
        crate::routes::plugins::list_plugins,
        crate::routes::plugins::uninstall_plugin,
        crate::routes::plugins::uninstall_plugin_version,
        crate::routes::plugins::enable_plugin,
        crate::routes::plugins::disable_plugin,
        crate::routes::plugins::get_plugin_config,
        crate::routes::plugins::update_plugin_config,
        crate::routes::plugins::plugin_image,
        crate::routes::plugins::plugin_manifest,
        crate::routes::remote::apply,
        crate::routes::remote::remote_image_proxy,
        crate::routes::remote::search,
        crate::routes::remote::list_remote_images,
        crate::routes::remote::remote_image_providers,
        crate::routes::remote::download_remote_image,
        crate::routes::sessions::list_sessions,
        crate::routes::sessions::send_playstate_command,
        crate::routes::sessions::report_playing_start,
        crate::routes::sessions::report_playing_progress,
        crate::routes::sessions::report_playing_stopped,
        crate::routes::sessions::report_capabilities,
        crate::routes::sessions::report_capabilities_doc_alias_1,
        crate::routes::sessions::mark_played,
        crate::routes::sessions::mark_unplayed,
        crate::routes::sessions::mark_played_user,
        crate::routes::sessions::mark_unplayed_user,
        crate::routes::sessions::mark_favorite,
        crate::routes::sessions::unmark_favorite,
        crate::routes::sessions::mark_favorite_user,
        crate::routes::sessions::unmark_favorite_user,
        crate::routes::shows::get_seasons,
        crate::routes::shows::get_episodes,
        crate::routes::shows::next_up,
        crate::routes::startup::get_startup_config,
        crate::routes::startup::update_startup_config,
        crate::routes::startup::get_first_user,
        crate::routes::startup::update_startup_user,
        crate::routes::startup::startup_remote_access,
        crate::routes::startup::complete_startup,
        crate::routes::system::health,
        crate::routes::system::health_doc_alias_1,
        crate::routes::system::system_info,
        crate::routes::system::public_system_info,
        crate::routes::system::ping,
        crate::routes::system::ping_post,
        crate::routes::system::restart_server,
        crate::routes::system::shutdown_server,
        crate::routes::system::system_storage_info,
        crate::routes::system::system_endpoint,
        crate::routes::system::get_configuration,
        crate::routes::system::update_configuration,
        crate::routes::system::branding_configuration,
        crate::routes::system::branding_configuration_doc_alias_1,
        crate::routes::system::update_branding_configuration,
        crate::routes::system::activity_log_entries,
        crate::routes::system::branding_css,
        crate::routes::system::branding_css_doc_alias_1,
        crate::routes::system::get_utc_time,
        crate::routes::system::cultures,
        crate::routes::system::countries,
        crate::routes::system::drives,
        crate::routes::system::directory_contents,
        crate::routes::system::parent_path,
        crate::routes::tasks::list_tasks,
        crate::routes::tasks::get_task,
        crate::routes::tasks::start_task,
        crate::routes::tasks::stop_task,
        crate::routes::trickplay::trickplay_file,
        crate::routes::trickplay::trickplay_file_doc_alias_1,
        crate::routes::users::public_users,
        crate::routes::users::authenticate_by_name,
        crate::routes::users::logout,
        crate::routes::users::list_users,
        crate::routes::users::get_me,
        crate::routes::users::create_user,
        crate::routes::users::get_user,
        crate::routes::users::delete_user,
        crate::routes::users::update_user_policy,
        crate::routes::users::update_user_password,
        crate::routes::users::get_user_configuration,
        crate::routes::users::update_user_configuration,
        crate::routes::users::list_api_keys,
        crate::routes::users::create_api_key,
        crate::routes::users::revoke_api_key,
        crate::routes::users::list_devices,
        crate::routes::users::delete_device,
        crate::routes::users::quick_connect_enabled,
        crate::routes::users::quick_connect_authorize,
        crate::routes::users::get_display_prefs,
        crate::routes::users::update_display_prefs,
        crate::syncplay::list_groups,
        crate::syncplay::new_group,
        crate::syncplay::join_group,
        crate::syncplay::leave_group,
        crate::syncplay::pause_group,
        crate::syncplay::unpause_group,
        crate::syncplay::seek_group,
        crate::syncplay::set_queue,
        crate::syncplay::ping_noop,
        crate::syncplay::ping_noop_doc_alias_1,
        crate::ws::ws_handler,
        crate::ws::ws_handler_doc_alias_1,
    )
)]
pub struct ApiDoc;

struct SecuritySchemes;

impl Modify for SecuritySchemes {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "token",
            SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::with_description(
                "X-Emby-Token",
                "Access token from `POST /Users/AuthenticateByName` or an API key. Clients may \
                 instead send it as `Token=\"...\"` in the `Authorization: MediaBrowser ...` header.",
            ))),
        );
        components.add_security_scheme(
            "stream_token",
            SecurityScheme::ApiKey(ApiKey::Query(ApiKeyValue::with_description(
                "stream_token",
                "Item-scoped media token from `POST /Items/{item_id}/StreamToken` or a \
                 PlaybackInfo `TranscodingUrl`.",
            ))),
        );
    }
}

/// `/swagger` (the UI) and `/api-docs/openapi.json` (the spec). Debug builds only.
#[cfg(debug_assertions)]
pub fn routes() -> axum::Router<crate::state::AppState> {
    utoipa_swagger_ui::SwaggerUi::new("/swagger")
        .url("/api-docs/openapi.json", ApiDoc::openapi())
        .into()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use regex::Regex;
    use utoipa::OpenApi;

    use super::ApiDoc;

    fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// Every `(METHOD, path)` the routers register, read from the `.route(...)` calls in
    /// this crate's source.
    fn registered_routes() -> BTreeSet<(String, String)> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        let call = Regex::new(r#"\.route\(\s*"([^"]+)""#).unwrap();
        let method = Regex::new(r"(?:^|[.\s:])(get|post|delete|put|patch|head)\(").unwrap();
        let mut routes = BTreeSet::new();
        for file in files.iter().filter(|f| !f.ends_with("openapi.rs")) {
            let text = std::fs::read_to_string(file).unwrap();
            for m in call.captures_iter(&text) {
                let start = m.get(0).unwrap().start() + ".route".len();
                let mut depth = 0;
                let end = text[start..]
                    .char_indices()
                    .find_map(|(i, c)| {
                        match c {
                            '(' => depth += 1,
                            ')' => {
                                depth -= 1;
                                if depth == 0 {
                                    return Some(start + i);
                                }
                            }
                            _ => {}
                        }
                        None
                    })
                    .unwrap();
                let args = &text[m.get(1).unwrap().end()..end];
                for mm in method.captures_iter(args) {
                    routes.insert((mm[1].to_ascii_uppercase(), m[1].to_string()));
                }
            }
        }
        routes
    }

    fn documented_routes() -> (BTreeSet<(String, String)>, Vec<String>) {
        let spec = serde_json::to_value(ApiDoc::openapi()).unwrap();
        let mut routes = BTreeSet::new();
        let mut ids = Vec::new();
        for (path, item) in spec["paths"].as_object().unwrap() {
            for (method, op) in item.as_object().unwrap() {
                if let Some(id) = op.get("operationId").and_then(|v| v.as_str()) {
                    ids.push(id.to_string());
                    routes.insert((method.to_ascii_uppercase(), path.clone()));
                }
            }
        }
        (routes, ids)
    }

    #[test]
    fn openapi_covers_router() {
        let registered = registered_routes();
        assert!(registered.len() > 150, "found only {} routes", registered.len());
        let (documented, _) = documented_routes();
        let undocumented: Vec<_> = registered.difference(&documented).collect();
        let stale: Vec<_> = documented.difference(&registered).collect();
        assert!(undocumented.is_empty(), "routes without #[utoipa::path]: {undocumented:?}");
        assert!(stale.is_empty(), "documented routes no router registers: {stale:?}");
    }

    #[test]
    fn operation_ids_are_unique() {
        let (_, mut ids) = documented_routes();
        let total = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), total, "duplicate operationId");
    }
}
