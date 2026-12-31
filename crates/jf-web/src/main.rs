mod api;
mod app;
mod build_info;
mod cast;
mod dashboard;
mod icons;
mod identify;
mod image_picker;
mod library_providers;
mod models;
mod person;
mod playback_reports;
mod playback_transfer;
mod player;
mod plugins_page;
mod remote_commands;
mod router;
mod server_socket;
mod settings;
mod skip_segment;
mod taken_over;
mod trickplay;
mod trickplay_settings;

fn main() {
    yew::Renderer::<app::App>::new().render();
}
