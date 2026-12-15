//! Test của link chia sẻ không hạn (cả hai database): cần thêm `files.share_permanent`; tải được như link thường, cùng
//! header an toàn; thu hồi được; khách khác 404; `expires_at` và `permanent` phải khớp nhau.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::testing::upload_http;

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .tenant("a")
        .tenant_dedicated("b")
        .user_in("a", "ada", 0xada, &["files.upload", "files.share", "files.share_permanent"])
        .user_in("a", "eve", 0xe7e, &["files.upload", "files.share"])
        .user_in("a", "solo", 0x5010, &["files.upload", "files.share_permanent"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn uploaded(app: &TestApp, token: &str) -> String {
    let (status, body) = upload_http(app, token, "avatar.txt", "text/plain", b"avatar").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["file"]["id"].as_str().unwrap().to_owned()
}

async fn share(app: &TestApp, token: &str, id: &str, body: Value) -> TestResponse {
    let path = format!("/api/v1/files/{id}/share-links");
    app.post(&path).token(token).json(body).send().await.unwrap()
}

fn code(answer: &TestResponse) -> (StatusCode, Option<String>) {
    (answer.status_code(), answer.json()["code"].as_str().map(str::to_owned))
}

fn field_codes(answer: &TestResponse) -> Vec<(String, String)> {
    let errors = answer.json()["errors"].as_array().cloned().unwrap_or_default();
    errors
        .iter()
        .map(|error| {
            (
                error["field"].as_str().unwrap_or_default().to_owned(),
                error["code"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn link_khong_han_can_permission_rieng_va_thu_hoi_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada_file = uploaded(&app, "ada").await;
        let eve_file = uploaded(&app, "eve").await;
        let solo_file = uploaded(&app, "solo").await;
        let permanent = json!({"permanent": true});

        // Thiếu `files.share_permanent`, hay thiếu `files.share`: 403.
        let denied = share(&app, "eve", &eve_file, permanent.clone()).await;
        assert_eq!(code(&denied), (StatusCode::FORBIDDEN, Some("permission_denied".to_owned())));
        let denied = share(&app, "solo", &solo_file, permanent.clone()).await;
        assert_eq!(code(&denied), (StatusCode::FORBIDDEN, Some("permission_denied".to_owned())));
        // Không có hạn mà không `permanent`; có hạn kèm `permanent`: 422 nêu đúng trường.
        let missing = share(&app, "ada", &ada_file, json!({})).await;
        assert_eq!(missing.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(field_codes(&missing), [("expires_at".to_owned(), "required".to_owned())]);
        let later = (Timestamp::now() + Duration::from_hours(1)).to_rfc3339();
        let both =
            share(&app, "ada", &ada_file, json!({"permanent": true, "expires_at": later})).await;
        assert_eq!(field_codes(&both), [("expires_at".to_owned(), "not_allowed".to_owned())]);
        // File của người khác: vẫn theo luật xem của `files`.
        let foreign = share(&app, "ada", &eve_file, permanent.clone()).await;
        assert_eq!(foreign.status_code(), StatusCode::NOT_FOUND);

        let answer = share(&app, "ada", &ada_file, permanent.clone()).await;
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        let data = answer.json()["data"].clone();
        assert_eq!(data["permanent"], true);
        assert_eq!(data["expires_at"], Value::Null);
        assert_eq!(data["status"], "active");
        let url = data["url"].as_str().unwrap().to_owned();
        let link_id = data["id"].as_str().unwrap().to_owned();

        // Tải không đăng nhập, cùng header an toàn như link thường.
        let download = app.get(&url).send().await.unwrap();
        assert_eq!(download.status_code(), StatusCode::OK, "{}", download.text());
        assert_eq!(download.body(), b"avatar");
        assert_eq!(download.header("x-content-type-options"), "nosniff");
        assert!(download.header("content-disposition").starts_with("attachment"));
        assert_eq!(download.header("cache-control"), "private, no-store");

        // Khách khác: cùng token với tiền tố khách `b` là 404.
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let a_prefix = format!("t{}.", a.id().as_uuid().simple());
        let swapped = url.replace(&a_prefix, &format!("t{}.", b.id().as_uuid().simple()));
        assert_ne!(swapped, url);
        let other = app.get(&swapped).send().await.unwrap();
        assert_eq!(
            code(&other),
            (StatusCode::NOT_FOUND, Some("files.share_link_not_found".to_owned()))
        );

        // Danh sách: link không hạn hiện `permanent`, không hạn.
        let list = app
            .get(&format!("/api/v1/files/{ada_file}/share-links"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(list.json()["data"][0]["permanent"], true);
        assert_eq!(list.json()["data"][0]["expires_at"], Value::Null);

        // Thu hồi: link chết ngay.
        let revoke = app
            .delete(&format!("/api/v1/files/{ada_file}/share-links/{link_id}"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(revoke.status_code(), StatusCode::NO_CONTENT);
        let gone = app.get(&url).send().await.unwrap();
        assert_eq!(code(&gone), (StatusCode::GONE, Some("files.share_link_revoked".to_owned())));
    })
    .await
    .unwrap();
}
