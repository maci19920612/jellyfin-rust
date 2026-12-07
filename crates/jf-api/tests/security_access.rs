mod common;

use http::{Method, StatusCode};
use serde_json::{json, Value};

use common::TestHarness;

async fn make_user(h: &TestHarness, tok: &str, name: &str) -> String {
    let (st, user) = h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(tok),
            Some(json!({ "Name": name, "Password": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    user["Id"].as_str().unwrap().to_string()
}

async fn get_policy(h: &TestHarness, tok: &str, uid: &str) -> Value {
    let (st, user) = h
        .json_req(Method::GET, &format!("/Users/{uid}"), Some(tok), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    user["Policy"].clone()
}

#[tokio::test]
async fn existing_users_default_to_all_libraries() {
    let h = TestHarness::new("access_defaults").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let uid = make_user(&h, &tok, "bob").await;
    let policy = get_policy(&h, &tok, &uid).await;
    assert_eq!(policy["EnableAllFolders"], json!(true));
    assert_eq!(policy["EnabledFolders"], json!([]));
    assert!(policy["MaxParentalRating"].is_null());
}

#[tokio::test]
async fn policy_roundtrip() {
    let h = TestHarness::new("access_roundtrip").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let uid = make_user(&h, &tok, "bob").await;
    let lib = h
        .state
        .db
        .create_library("Movies", "movies", &["/media".to_string()])
        .await
        .unwrap();

    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&tok),
            Some(json!({
                "IsAdministrator": false,
                "IsDisabled": false,
                "EnableAllFolders": false,
                "EnabledFolders": [lib.id],
                "MaxParentalRating": 13
            })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let policy = get_policy(&h, &tok, &uid).await;
    assert_eq!(policy["EnableAllFolders"], json!(false));
    assert_eq!(policy["EnabledFolders"], json!([lib.id]));
    assert_eq!(policy["MaxParentalRating"], json!(13));

    // Absent fields keep the stored values.
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&tok),
            Some(json!({ "IsAdministrator": false, "IsDisabled": false })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let policy = get_policy(&h, &tok, &uid).await;
    assert_eq!(policy["EnableAllFolders"], json!(false));
    assert_eq!(policy["EnabledFolders"], json!([lib.id]));
    assert_eq!(policy["MaxParentalRating"], json!(13));
}

#[tokio::test]
async fn policy_null_clears_max_rating() {
    let h = TestHarness::new("access_null_clears").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let uid = make_user(&h, &tok, "bob").await;
    for (body, want) in [
        (json!({ "MaxParentalRating": 10 }), json!(10)),
        (json!({ "MaxParentalRating": null }), Value::Null),
    ] {
        let (st, _) = h
            .json_req(
                Method::POST,
                &format!("/Users/{uid}/Policy"),
                Some(&tok),
                Some(body),
            )
            .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert_eq!(get_policy(&h, &tok, &uid).await["MaxParentalRating"], want);
    }
}

async fn post_policy(h: &TestHarness, tok: &str, uid: &str, body: Value) -> StatusCode {
    h.json_req(Method::POST, &format!("/Users/{uid}/Policy"), Some(tok), Some(body))
        .await
        .0
}

#[tokio::test]
async fn policy_access_keys_keep_admin_and_disabled_flags() {
    let h = TestHarness::new("access_keep_flags").await;
    let (tok, admin_id) = h.complete_setup_and_login().await;
    let bob = make_user(&h, &tok, "bob").await;
    let carol = make_user(&h, &tok, "carol").await;
    let promote = json!({ "IsAdministrator": true, "IsDisabled": false });
    assert_eq!(post_policy(&h, &tok, &bob, promote).await, StatusCode::NO_CONTENT);
    let disable = json!({ "IsAdministrator": false, "IsDisabled": true });
    assert_eq!(post_policy(&h, &tok, &carol, disable).await, StatusCode::NO_CONTENT);

    // What the dashboard's Library Access and Parental Control tabs send.
    let access = json!({ "EnableAllFolders": true, "EnabledFolders": [], "MaxParentalRating": 12 });
    for uid in [&admin_id, &bob, &carol] {
        let st = post_policy(&h, &tok, uid, access.clone()).await;
        assert_eq!(st, StatusCode::NO_CONTENT, "{uid}");
    }
    let want = [(&admin_id, true, false), (&bob, true, false), (&carol, false, true)];
    for (uid, admin, disabled) in want {
        let policy = get_policy(&h, &tok, uid).await;
        assert_eq!(policy["IsAdministrator"], json!(admin), "{uid}");
        assert_eq!(policy["IsDisabled"], json!(disabled), "{uid}");
        assert_eq!(policy["MaxParentalRating"], json!(12), "{uid}");
    }
}

#[tokio::test]
async fn policy_refuses_to_remove_the_last_enabled_admin() {
    let h = TestHarness::new("access_last_admin").await;
    let (tok, admin_id) = h.complete_setup_and_login().await;
    let demote = json!({ "IsAdministrator": false });
    let disable = json!({ "IsDisabled": true });
    for body in [demote.clone(), disable.clone()] {
        assert_eq!(post_policy(&h, &tok, &admin_id, body).await, StatusCode::CONFLICT);
    }
    // A disabled admin does not count.
    let carol = make_user(&h, &tok, "carol").await;
    let disabled_admin = json!({ "IsAdministrator": true, "IsDisabled": true });
    assert_eq!(post_policy(&h, &tok, &carol, disabled_admin).await, StatusCode::NO_CONTENT);
    assert_eq!(post_policy(&h, &tok, &admin_id, demote.clone()).await, StatusCode::CONFLICT);
    let policy = get_policy(&h, &tok, &admin_id).await;
    assert_eq!(policy["IsAdministrator"], json!(true));
    assert_eq!(policy["IsDisabled"], json!(false));

    // With a second enabled admin the first may step down; the second is then the last one.
    let bob = make_user(&h, &tok, "bob").await;
    let promote = json!({ "IsAdministrator": true });
    assert_eq!(post_policy(&h, &tok, &bob, promote).await, StatusCode::NO_CONTENT);
    assert_eq!(post_policy(&h, &tok, &admin_id, demote).await, StatusCode::NO_CONTENT);
    let login = json!({ "Username": "bob", "Pw": "good-pw" });
    let (st, auth) = h
        .json_req(Method::POST, "/Users/AuthenticateByName", None, Some(login))
        .await;
    assert_eq!(st, StatusCode::OK);
    let bob_tok = auth["AccessToken"].as_str().unwrap().to_string();
    assert_eq!(post_policy(&h, &bob_tok, &bob, disable).await, StatusCode::CONFLICT);
    assert_eq!(get_policy(&h, &bob_tok, &bob).await["IsDisabled"], json!(false));
}

#[tokio::test]
async fn deleting_the_last_enabled_admin_is_refused() {
    let h = TestHarness::new("access_delete_last_admin").await;
    let (tok, admin_id) = h.complete_setup_and_login().await;
    let delete = |uid: String| {
        let h = &h;
        let tok = tok.clone();
        async move {
            h.json_req(Method::DELETE, &format!("/Users/{uid}"), Some(&tok), None)
                .await
                .0
        }
    };
    // A disabled admin does not count.
    let carol = make_user(&h, &tok, "carol").await;
    let disabled_admin = json!({ "IsAdministrator": true, "IsDisabled": true });
    assert_eq!(post_policy(&h, &tok, &carol, disabled_admin).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(admin_id.clone()).await, StatusCode::CONFLICT);
    let (st, user) = h
        .json_req(Method::GET, &format!("/Users/{admin_id}"), Some(&tok), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(user["Policy"]["IsAdministrator"], json!(true));

    // One of two enabled admins may be deleted.
    let bob = make_user(&h, &tok, "bob").await;
    let promote = json!({ "IsAdministrator": true });
    assert_eq!(post_policy(&h, &tok, &bob, promote).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(bob.clone()).await, StatusCode::NO_CONTENT);
    let (st, _) = h
        .json_req(Method::GET, &format!("/Users/{bob}"), Some(&tok), None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(delete(bob).await, StatusCode::NOT_FOUND);
    // A disabled admin is not the last enabled one and can be deleted.
    assert_eq!(delete(carol).await, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn policy_rejects_unknown_library() {
    let h = TestHarness::new("access_unknown_lib").await;
    let (tok, _) = h.complete_setup_and_login().await;
    let uid = make_user(&h, &tok, "bob").await;
    let (st, _) = h
        .json_req(
            Method::POST,
            &format!("/Users/{uid}/Policy"),
            Some(&tok),
            Some(json!({
                "EnableAllFolders": false,
                "EnabledFolders": ["00000000000000000000000000000000"]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
