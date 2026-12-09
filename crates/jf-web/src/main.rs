mod api;
mod app;
mod cast;
mod dashboard;
mod icons;
mod library_providers;
mod models;
mod person;
mod player;
mod plugins_page;
mod router;
mod settings;

fn main() {
    cast::init_cast_framework();
    yew::Renderer::<app::App>::new().render();
}
