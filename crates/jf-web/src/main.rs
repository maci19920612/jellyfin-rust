mod api;
mod app;
mod icons;
mod models;
mod player;
mod router;

fn main() {
    yew::Renderer::<app::App>::new().render();
}
