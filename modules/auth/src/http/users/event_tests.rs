use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::mfa::service::tests::code_at;
use crate::testing::recorded_events;

/// Mỗi thay đổi ghi một event, đúng người làm, và không event nào chứa bí mật.
#[tokio::test]
async fn moi_thay_doi_ghi_event_khong_lo_bi_mat() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let root = Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        let admin = bearer(&app, "root@example.com", PASSWORD).await;

        let body = json!({"email": "bob@example.com", "name": "Bob", "password": PASSWORD});
        let (_, _, bob) = call(&app, "POST", "/users", Some(&admin), Some(body)).await;
        let bob_id = bob["data"]["id"].as_str().unwrap().to_owned();
        let body = json!({"name": "reader", "permissions": ["auth.users.read"]});
        let (_, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        let body = json!({"role_ids": [role["data"]["id"]]});
        let path = format!("/users/{bob_id}/roles");
        let (status, _, _) = call(&app, "PUT", &path, Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        let body = json!({"disabled": true});
        let path = format!("/users/{bob_id}");
        call(&app, "PATCH", &path, Some(&admin), Some(body)).await;
        let body = json!({"name": "agent", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (_, _, key) = call(&app, "POST", "/api-keys", Some(&admin), Some(body)).await;
        let (_, _, setup) = call(&app, "POST", "/me/mfa/totp", Some(&admin), Some(json!({"current_password": PASSWORD}))).await;
        let secret = setup["data"]["secret"].as_str().unwrap().to_owned();
        let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
        let body = json!({"code": code_at(&secret, now)});
        let (_, _, codes) =
            call(&app, "POST", "/me/mfa/totp/confirm", Some(&admin), Some(body)).await;

        let events = recorded_events(&services.database).await;
        let names: Vec<&str> = events.iter().map(|(name, ..)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "auth.user_created", // `ada` của router test
                "auth.user_created", // root, bằng CLI
                "auth.signed_in",
                "auth.user_created",
                "auth.email_verification_requested", // mail xác minh cho bob
                "auth.role_created",
                "auth.user_roles_changed",
                "auth.access_revoked", // khoá bob: dừng thứ bob dựng để làm thay mình
                "auth.user_updated",
                "auth.api_key_created",
                "auth.mfa_enabled",
            ]
        );
        // Do người tạo bằng CLI ("hệ thống") và do quản trị viên làm.
        assert_eq!(events[1].1, None);
        assert!(events[3..].iter().all(|(_, actor, ..)| *actor == Some(root.id)));
        assert_eq!(events[3].2.as_deref(), Some(format!("auth.user:{bob_id}").as_str()));
        let disabled: serde_json::Value = serde_json::from_str(&events[8].3).unwrap();
        assert!(disabled["before"]["disabled_at"].is_null());
        assert!(disabled["after"]["disabled_at"].is_string());
        let roles: serde_json::Value = serde_json::from_str(&events[6].3).unwrap();
        assert_eq!(roles, json!({"before": [], "after": ["reader"]}));

        let everything: String = events.iter().map(|(.., payload)| payload.as_str()).collect();
        for secret_value in [
            PASSWORD,
            key["data"]["key"].as_str().unwrap(),
            &secret,
            codes["data"]["recovery_codes"][0].as_str().unwrap(),
            &crate::testing::last_token(&services),
        ] {
            assert!(!everything.contains(secret_value), "a secret leaked into an event");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quan_tri_vien_dat_mat_khau_cho_tai_khoan_chua_co() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        let admin = bearer(&app, "root@example.com", PASSWORD).await;
        let body = json!({"email": "bob@example.com", "name": "Bob"});
        let (_, _, created) = call(&app, "POST", "/users", Some(&admin), Some(body)).await;
        let path = format!("/users/{}/password", created["data"]["id"].as_str().unwrap());

        let body = json!({"password": PASSWORD});
        let (status, _, _) = call(&app, "PUT", &path, Some(&admin), Some(body.clone())).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        bearer(&app, "bob@example.com", PASSWORD).await;
        let (status, _, problem) = call(&app, "PUT", &path, Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "auth.password_already_set");
    })
    .await
    .unwrap();
}
