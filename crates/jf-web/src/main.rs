mod api;
mod app;
mod dashboard;
mod icons;
mod models;
mod player;
mod router;
mod settings;

fn main() {
    yew::Renderer::<app::App>::new().render();
}
