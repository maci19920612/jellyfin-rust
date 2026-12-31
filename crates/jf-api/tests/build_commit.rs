mod common;

use http::{Method, StatusCode};

use jf_api::build_router;

use common::TestHarness;

#[tokio::test]
async fn system_info_exposes_build_commit_only_when_authenticated() {
    let mut h = TestHarness::new("build_commit").await;
    h.state = h.state.clone().with_build_info("abc1234", true);
    h.app = build_router(h.state.clone());

    // Public info must keep Version = "12.4.0" and MUST NOT leak build commit info.
    let (st, pub_info) = h
        .json_req(Method::GET, "/System/Info/Public", None, None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pub_info["Version"], "12.4.0");
    assert!(
        pub_info.get("BuildCommit").is_none(),
        "BuildCommit leaked on /System/Info/Public: {pub_info}"
    );
    assert!(
        pub_info.get("BuildDirty").is_none(),
        "BuildDirty leaked on /System/Info/Public: {pub_info}"
    );

    // Authenticated /System/Info must keep Version = "12.4.0" and include BuildCommit + BuildDirty.
    let (token, _) = h.complete_setup_and_login().await;
    let (st, info) = h
        .json_req(Method::GET, "/System/Info", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(info["Version"], "12.4.0");
    assert_eq!(info["BuildCommit"], "abc1234");
    assert_eq!(info["BuildDirty"], true);
}

#[tokio::test]
async fn system_info_says_unknown_when_no_build_commit_was_given() {
    let h = TestHarness::new("build_commit_unknown").await;
    let (token, _) = h.complete_setup_and_login().await;
    let (st, info) = h
        .json_req(Method::GET, "/System/Info", Some(&token), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(info["BuildCommit"], "unknown");
    assert_eq!(info["BuildDirty"], false);
}
