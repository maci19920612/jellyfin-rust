mod api;
mod app;
mod cast;
mod dashboard;
mod icons;
mod models;
mod player;
mod router;
mod settings;

fn main() {
    cast::init_cast_framework();
    yew::Renderer::<app::App>::new().render();
}
