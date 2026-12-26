//! Tài khoản vừa tạo mà bản sao đọc chưa thấy (`TestDatabase::freeze_reads`): lần bấm link rút đầu tiên vẫn được ghi, nhân sự vẫn
//! ghi được câu trả lời của người đó. Module thật, cả SQLite và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

/// Gọi `/api/v1/privacy{uri}` bằng nhân sự.
async fn staff(
    app: &TestApp,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1/privacy{uri}")).token("staff");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

#[tokio::test]
async fn link_rut_cua_tai_khoan_vua_tao_duoc_ghi_khi_ban_sao_doc_tre() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-new-{}", Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .principal("staff", Principal::with_all_permissions(Uuid::from_u128(1)));
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let purpose = json!({
            "key": "offers", "name": "Offers", "notice": "We send offers. You may withdraw at any time.",
            "data_kinds": ["email"],
        });
        let (status, purpose) = staff(&app, Method::POST, "/purposes", Some(purpose)).await;
        assert_eq!(status, StatusCode::CREATED, "{purpose}");
        let purpose = purpose["data"]["id"].as_str().unwrap().to_owned();

        test.freeze_reads(app.database()).await.unwrap();
        let accounts = app.api::<dyn Accounts>().unwrap();
        for by_link in [true, false] {
            let email = format!("new-{by_link}@example.com");
            let account = NewAccount::new(email, "New".to_owned());
            let id = accounts.create(&app.default_tenant(), account).await.unwrap().id;
            if by_link {
                let uri = format!("/subjects/{id}/withdrawal-token?purpose_id={purpose}");
                let (status, token) = staff(&app, Method::GET, &uri, None).await;
                assert_eq!(status, StatusCode::OK, "{token}");
                let token = json!({"token": token["data"]["token"]});
                let link = app.post("/api/v1/privacy/withdrawals").json(token);
                assert_eq!(link.send().await.unwrap().status_code(), StatusCode::OK);
            } else {
                let uri = format!("/users/{id}/consents/{purpose}");
                let body = json!({"granted": false, "notice_version": 1, "channel": "paper"});
                let (status, answer) = staff(&app, Method::PUT, &uri, Some(body)).await;
                assert_eq!(status, StatusCode::OK, "{answer}");
            }
            let uri = format!("/users/{id}/consents");
            let (_, states) = staff(&app, Method::GET, &uri, None).await;
            assert_eq!(states["data"].as_array().unwrap().len(), 1, "{by_link}: {states}");
            assert_eq!(states["data"][0]["granted"], false, "{states}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
