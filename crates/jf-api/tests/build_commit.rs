mod common;

use http::{Method, StatusCode};

use common::TestHarness;

#[tokio::test]
async fn system_info_exposes_build_commit_only_when_authenticated() {
    let h = TestHarness::new("build_commit").await;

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
    let commit = info["BuildCommit"]
        .as_str()
        .expect("BuildCommit should be a string");
    assert!(!commit.trim().is_empty(), "BuildCommit must not be empty");
    assert_eq!(commit, jf_api::build_info::COMMIT);
    let dirty = info["BuildDirty"]
        .as_bool()
        .expect("BuildDirty should be a bool");
    assert_eq!(dirty, jf_api::build_info::DIRTY);
}
