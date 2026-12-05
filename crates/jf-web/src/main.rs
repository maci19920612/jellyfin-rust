mod api;
mod app;
mod icons;
mod models;
mod player;

fn main() {
    yew::Renderer::<app::App>::new().render();
}
