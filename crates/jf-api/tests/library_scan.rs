//! Scanning one library through `POST /Items/{libraryId}/Refresh`, the call upstream clients and
//! the web client's "Scan library" make.

mod common;

use std::time::Duration;

use common::{ScratchDir, TestHarness};
use http::{Method, StatusCode};

#[tokio::test]
async fn refreshing_a_library_scans_only_that_library() {
    let media = ScratchDir::new("scan_one_library");
    let (first_dir, second_dir) = (media.path().join("first"), media.path().join("second"));
    std::fs::create_dir_all(&first_dir).unwrap();
    std::fs::create_dir_all(&second_dir).unwrap();
    let h = TestHarness::new_with_media("scan_one_library", media.path().to_path_buf()).await;
    let (token, _) = h.complete_setup_and_login().await;
    let db = &h.state.db;
    let first = db.create_library("First", "movies", &[first_dir.to_string_lossy().into_owned()]).await.unwrap();
    db.create_library("Second", "movies", &[second_dir.to_string_lossy().into_owned()]).await.unwrap();
    let alpha = first_dir.join("Alpha (2001).mkv");
    let beta = second_dir.join("Beta (2002).mkv");
    std::fs::write(&alpha, b"dummy").unwrap();
    std::fs::write(&beta, b"dummy").unwrap();

    let url = format!(
        "/Items/{}/Refresh?Recursive=true&MetadataRefreshMode=Default&ImageRefreshMode=Default\
         &ReplaceAllMetadata=false&ReplaceAllImages=false",
        first.id
    );
    let (st, _) = h.json_req(Method::POST, &url, Some(&token), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // The scan holds the flag from the moment the request starts it.
    let mut waited = Duration::ZERO;
    while h.state.library_scan_running() {
        assert!(waited < Duration::from_secs(20), "the scan did not finish");
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += Duration::from_millis(50);
    }
    assert!(db.get_item_by_path(&alpha.to_string_lossy()).await.unwrap().is_some(), "the library was scanned");
    assert!(db.get_item_by_path(&beta.to_string_lossy()).await.unwrap().is_none(), "the other library was not");
}
