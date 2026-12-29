//! Lệnh của client OAuth đã được một người vừa xác nhận lại duyệt: chạy như của API key, không đòi client xác nhận lại.
//! Chạy trên SQLite và Postgres.

use super::*;
use crate::http::test_support::call_with;

async fn ask_approve_run(
    app: &TestApp,
    agent: &str,
    approver: &str,
    (method, path, about): (&str, &str, &str),
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (_, headers, _) = call(app, "GET", about, Some(approver), None).await;
    let tag = headers["etag"].to_owned();
    let key = uuid::Uuid::now_v7().to_string();
    let base =
        [("authorization", agent), ("if-match", tag.as_str()), ("idempotency-key", key.as_str())];
    let (status, _, asked) = call_with(app, method, path, &base, body.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "xin {path}: {asked}");
    let id = asked["data"]["id"].as_str().unwrap().to_owned();
    let decided = app
        .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
        .header("authorization", approver)
        .send()
        .await
        .unwrap();
    assert_eq!(decided.status_code(), StatusCode::OK, "{}", decided.text());
    let with = [base[0], base[1], base[2], ("autoxide-approval", id.as_str())];
    let (status, _, ran) = call_with(app, method, path, &with, body).await;
    (status, ran)
}

#[tokio::test]
async fn lenh_da_duyet_cua_client_oauth_chay_duoc() {
    TestDatabase::run(async |test| {
        let (app, session, tenant) = oauth_setup(test).await;
        let services = crate::testing::services(test).await;
        let mut ids = Vec::new();
        for name in ["v1", "v2"] {
            let input = NewUser {
                email: format!("{name}@example.com"),
                name: name.to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            ids.push(services.users.create(&tenant, Actor::system(), input).await.unwrap().id);
        }
        let names = ["auth.users.manage", "auth.users.read", "auth.roles.manage", "auth.support_access.manage", "auth.passkeys.manage"];
        let resource = format!("{PUBLIC}/api/v1");
        let (client, token) = pending_request(&app, &resource).await;
        let proof = json!({"method": "password", "password": PASSWORD});
        let (status, _, proof) = call(&app, "POST", "/me/reauth", Some(&session), Some(proof)).await;
        assert_eq!(status, StatusCode::OK, "{proof}");
        let decision = json!({"permissions": names, "reauth_token": proof["data"]["reauth_token"]});
        let path = format!("/oauth/requests/{token}/approve");
        let (status, _, approved) = call(&app, "POST", &path, Some(&session), Some(decision)).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let code = query_of(approved["data"]["redirect_to"].as_str().unwrap())["code"].clone();
        let (status, tokens) = exchange_for(&app, &client, &code, pkce_verifier(), &resource).await;
        assert_eq!(status, StatusCode::OK, "{tokens}");
        let oauth = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        let body = json!({"name": "robot", "kind": "agent", "permissions": names, "current_password": PASSWORD});
        let (status, _, key) = call(&app, "POST", "/api-keys", Some(&session), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{key}");
        let key = format!("Bearer {}", key["data"]["key"].as_str().unwrap());
        let strong = json!({"name": "strong", "permissions": ["auth.support_access.manage"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&session), Some(strong)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let give = json!({"role_ids": [role["data"]["id"]]});
        for (who, token, id) in [("api-key", &key, ids[0]), ("oauth", &oauth, ids[1])] {
            let about = format!("/users/{id}");
            // Trao role rủi ro cao (service đòi xác nhận riêng), permission `destructive`, xoá tài khoản.
            for (method, path, body, expected) in [
                ("PUT", format!("{about}/roles"), Some(give.clone()), StatusCode::OK),
                ("DELETE", format!("{about}/passkeys"), None, StatusCode::NO_CONTENT),
                ("DELETE", about.clone(), None, StatusCode::NO_CONTENT),
            ] {
                let (status, ran) =
                    ask_approve_run(&app, token, &session, (method, &path, &about), body).await;
                assert_eq!(status, expected, "{who} {method} {path}: {ran}");
            }
        }
    })
    .await
    .unwrap();
}
