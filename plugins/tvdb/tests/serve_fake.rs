//! Runs the fake TheTVDB for manual checks of a local server, until stopped:
//!
//! ```text
//! cargo test -p jellyfin-rust-plugin-tvdb --test serve_fake -- --ignored --nocapture
//! ```
//!
//! It prints the base URL to put in the plugin's hidden `apiBaseUrl` setting, with the API key
//! `fake-key`.

mod support;

#[tokio::test]
#[ignore = "serves until stopped; for manual checks"]
async fn serve_fake_tvdb() {
    let fake = support::fake_tvdb().await;
    println!("fake TheTVDB at {} (API key {})", fake.base_url(), support::API_KEY);
    tokio::time::sleep(std::time::Duration::from_secs(4 * 60 * 60)).await;
}
