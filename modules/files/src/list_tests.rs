//! Test danh sách file `GET /files` và tool `files.list_files` (cả hai database): người thường chỉ thấy file của
//! mình; người có `files.manage` thấy mọi file trong khách và lọc được theo người tải lên; không sang khách khác.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::testing::upload_http;

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .tenant("a")
        .tenant_dedicated("b")
        .user_in("a", "ada", 0xada, &["files.upload"])
        .user_in("a", "eve", 0xe7e, &["files.upload"])
        .user_in("a", "boss", 0xb055, &["files.manage"])
        .user_in("a", "nobody", 0xb0d, &[])
        .user_in("b", "bob", 0xb0b, &["files.upload"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Tải lên một file; trả (ID file, ID người tải lên).
async fn uploaded(app: &TestApp, token: &str) -> (String, String) {
    let (status, body) = upload_http(app, token, "a.txt", "text/plain", b"x").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let file = &body["data"]["file"];
    (file["id"].as_str().unwrap().to_owned(), file["owner_id"].as_str().unwrap().to_owned())
}

fn ids(body: &Value) -> Vec<String> {
    body["data"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap().to_owned()).collect()
}

async fn rest(app: &TestApp, token: &str, query: &str) -> (StatusCode, Value) {
    let answer = app.get(&format!("/api/v1/files{query}")).token(token).send().await.unwrap();
    (answer.status_code(), answer.json())
}

async fn tool(app: &TestApp, token: &str, arguments: Value) -> (bool, Value) {
    let mcp = app.mcp(token).await.unwrap();
    let result =
        mcp.call_tool(autoxide_testkit::tool("files.list_files", arguments)).await.unwrap();
    (result.is_error == Some(true), result.structured_content.unwrap_or_default())
}

#[tokio::test]
async fn nguoi_quan_ly_thay_file_cua_moi_nguoi_trong_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (ada_file, ada) = uploaded(&app, "ada").await;
        let (eve_file, eve) = uploaded(&app, "eve").await;
        let (_bob_file, _) = uploaded(&app, "bob").await;

        // Người thường: chỉ file của mình, kể cả khi tự nêu `owner_id` của mình.
        let (status, own) = rest(&app, "ada", "").await;
        assert_eq!((status, ids(&own)), (StatusCode::OK, vec![ada_file.clone()]), "{own}");
        let (_, own) = rest(&app, "ada", &format!("?owner_id={ada}")).await;
        assert_eq!(ids(&own), vec![ada_file.clone()]);
        // Nêu `owner_id` của người khác: 403, không lộ gì.
        let (status, denied) = rest(&app, "ada", &format!("?owner_id={eve}")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
        assert_eq!(denied["code"], "permission_denied");

        // Người quản lý: mọi file của khách `a` (mới tải trước), không có file của khách `b`.
        let (status, all) = rest(&app, "boss", "").await;
        assert_eq!((status, ids(&all)), (StatusCode::OK, vec![eve_file.clone(), ada_file.clone()]));
        let (_, asc) = rest(&app, "boss", "?order=asc").await;
        assert_eq!(ids(&asc), vec![ada_file.clone(), eve_file.clone()]);
        let (_, one) = rest(&app, "boss", &format!("?owner_id={eve}")).await;
        assert_eq!(ids(&one), vec![eve_file.clone()]);
        let (_, none) = rest(&app, "boss", &format!("?owner_id={}", Uuid::now_v7())).await;
        assert!(ids(&none).is_empty());
        // Phân trang giữ nguyên.
        let (_, first) = rest(&app, "boss", "?limit=1").await;
        assert_eq!(ids(&first), vec![eve_file.clone()]);
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let (_, second) = rest(&app, "boss", &format!("?limit=1&cursor={cursor}")).await;
        assert_eq!(ids(&second), vec![ada_file.clone()]);

        // Không có permission nào: 403.
        let (status, denied) = rest(&app, "nobody", "").await;
        assert_eq!(
            (status, denied["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("permission_denied"))
        );
        // Khách `b`: chỉ file của chính nó.
        let (_, bob) = rest(&app, "bob", "").await;
        assert_eq!(ids(&bob).len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_danh_sach_file_cung_quyen_voi_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (ada_file, ada) = uploaded(&app, "ada").await;
        let (eve_file, eve) = uploaded(&app, "eve").await;

        let (failed, own) = tool(&app, "ada", json!({})).await;
        assert!(!failed, "{own}");
        assert_eq!(ids(&own), vec![ada_file.clone()]);
        let (failed, _) = tool(&app, "ada", json!({"owner_id": eve})).await;
        assert!(failed, "another user's files need `files.manage`");

        let (_, all) = tool(&app, "boss", json!({})).await;
        assert_eq!(ids(&all), vec![eve_file.clone(), ada_file.clone()]);
        let (_, one) = tool(&app, "boss", json!({"owner_id": ada})).await;
        assert_eq!(ids(&one), vec![ada_file.clone()]);
    })
    .await
    .unwrap();
}
