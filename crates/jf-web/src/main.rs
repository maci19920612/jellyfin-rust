mod api;
mod app;
mod models;
mod player;

fn main() {
    yew::Renderer::<app::App>::new().render();
}
