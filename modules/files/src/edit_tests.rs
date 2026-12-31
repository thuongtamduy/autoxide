//! Sửa tên và chữ thay ảnh qua REST và MCP (cả hai database): sửa ô nào chỉ đổi ô đó, `null` xoá; quyền, khách và phiên bản như đổi
//! tên; chữ có trong bản xuất dữ liệu cá nhân, event.

use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::testing::upload_http;
use crate::variants::render::tests::png;

pub(crate) async fn library(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .setting("AUTOXIDE_FILES_THUMBNAIL_SIZES", "off")
        .tenant("a")
        // Khách `c` chung database với `a`: chỉ cột `tenant_id` tách hai bên.
        .tenant("c")
        .user_in("a", "ada", 0xada, &["files.upload"])
        .user_in("a", "eve", 0xe7e, &["files.upload"])
        .user_in("a", "boss", 0xb055, &["files.manage"])
        .user_in("a", "nobody", 0xb0d, &[])
        .user_in("c", "cat", 0xca7, &["files.upload", "files.manage"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Tải lên một ảnh 60×40; trả ID.
pub(crate) async fn picture(app: &TestApp, who: &str, name: &str) -> String {
    let (status, body) = upload_http(app, who, name, "image/png", &png(60, 40, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let file = &body["data"]["file"];
    assert_eq!((&file["width"], &file["height"]), (&json!(60), &json!(40)), "{file}");
    file["id"].as_str().unwrap().to_owned()
}

/// Gọi tool; `Err`: `code` của lỗi (rỗng khi tool bị ẩn với người gọi).
pub(crate) async fn tool(
    app: &TestApp,
    who: &str,
    name: &str,
    input: Value,
) -> Result<Value, String> {
    let mcp = app.mcp(who).await.unwrap();
    match mcp.call_tool(autoxide_testkit::tool(&format!("files.{name}"), input)).await {
        Ok(result) => {
            let body = result.structured_content.unwrap_or_default();
            if result.is_error == Some(true) {
                return Err(body["code"].as_str().unwrap_or_default().to_owned());
            }
            Ok(body)
        }
        Err(_) => Err(String::new()),
    }
}

async fn patch(app: &TestApp, who: &str, id: &str, body: Value) -> (StatusCode, Value) {
    let path = format!("/api/v1/files/{id}");
    let answer = app.patch(&path).token(who).json(body).send().await.unwrap();
    (answer.status_code(), answer.json())
}

#[tokio::test]
async fn sua_chu_thay_anh_qua_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let app = library(test).await;
        let id = picture(&app, "ada", "am.png").await;
        let read = async |who: &str| {
            let path = format!("/api/v1/files/{id}");
            app.get(&path).token(who).send().await.unwrap().json()["data"].clone()
        };
        let fresh = read("ada").await;
        assert!(fresh["alt_text"].is_null() && fresh["labels"] == json!([]), "{fresh}");

        let (status, body) = patch(&app, "ada", &id, json!({"alt_text": "  Ấm trà xanh  "})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((&body["data"]["alt_text"], &body["data"]["name"]), (&json!("Ấm trà xanh"), &json!("am.png")));
        assert_ne!(body["data"]["version"], fresh["version"]);
        // Đổi tên không đụng chữ; gửi lại y nguyên, hay thân rỗng, không đổi gì.
        let (_, named) = patch(&app, "ada", &id, json!({"name": "tra.png"})).await;
        assert_eq!(named["data"]["alt_text"], "Ấm trà xanh");
        for same in [json!({"name": "tra.png", "alt_text": "Ấm trà xanh"}), json!({})] {
            let (status, again) = patch(&app, "ada", &id, same).await;
            assert_eq!((status, &again["data"]["version"]), (StatusCode::OK, &named["data"]["version"]));
        }
        // Danh sách và trang của người quản lý cũng có.
        let listed = app.get("/api/v1/files").token("boss").send().await.unwrap().json();
        assert_eq!(listed["data"][0]["alt_text"], "Ấm trà xanh");
        assert_eq!((&listed["data"][0]["width"], &listed["data"][0]["height"]), (&json!(60), &json!(40)));

        // MCP: cùng service, cùng kiểm phiên bản.
        let input = json!({"id": id, "alt_text": "A teapot", "version": fresh["version"]});
        assert_eq!(tool(&app, "ada", "update_file", input).await.unwrap_err(), "precondition_failed");
        let input = json!({"id": id, "alt_text": "A teapot", "version": named["data"]["version"]});
        let done = tool(&app, "ada", "update_file", input).await.unwrap();
        assert_eq!((&done["data"]["alt_text"], &done["data"]["name"]), (&json!("A teapot"), &json!("tra.png")));

        // Sai: báo mọi ô một lần, không đổi gì.
        let (status, bad) = patch(&app, "ada", &id, json!({"name": "a/b", "alt_text": "a\nb"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        let fields: Vec<&str> =
            bad["errors"].as_array().unwrap().iter().map(|one| one["field"].as_str().unwrap()).collect();
        assert_eq!(fields, ["name", "alt_text"]);
        let (status, _) = patch(&app, "ada", &id, json!({"alt_text": "x".repeat(1001)})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = patch(&app, "ada", &id, json!({"alt_text": "ă".repeat(1000)})).await;
        assert_eq!(status, StatusCode::OK);
        // `null` và chữ rỗng: xoá.
        for empty in [json!(null), json!("  ")] {
            patch(&app, "ada", &id, json!({"alt_text": "x"})).await;
            let (_, gone) = patch(&app, "ada", &id, json!({"alt_text": empty})).await;
            assert!(gone["data"]["alt_text"].is_null(), "{gone}");
        }

        // Người khác, khách khác: như không có file.
        for who in ["eve", "cat"] {
            let (status, denied) = patch(&app, who, &id, json!({"alt_text": "mine"})).await;
            assert_eq!((status, denied["code"].as_str()), (StatusCode::NOT_FOUND, Some("files.file_not_found")));
            let input = json!({"id": id, "alt_text": "mine"});
            assert_eq!(tool(&app, who, "update_file", input).await.unwrap_err(), "files.file_not_found");
        }
        let (status, _) = patch(&app, "nobody", &id, json!({"alt_text": "mine"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, by_boss) = patch(&app, "boss", &id, json!({"alt_text": "Của quản lý"})).await;
        assert_eq!((status, &by_boss["data"]["alt_text"]), (StatusCode::OK, &json!("Của quản lý")));

        // Event mang chữ trước và sau; bản xuất dữ liệu cá nhân có chữ và kích thước.
        let tenant = app.tenant("a").await.unwrap();
        let rows = tenant
            .db()
            .read_latest()
            .sql("SELECT payload FROM files_events WHERE tenant_id = :tenant AND name = 'files.file_updated' ORDER BY id DESC LIMIT 1")
            .all::<(String,)>()
            .await
            .unwrap();
        let event: Value = serde_json::from_str(&rows[0].0).unwrap();
        assert_eq!(event["after"]["alt_text"], "Của quản lý", "{event}");
        let (files, _) = crate::testing::service(test, crate::testing::no_limits()).await;
        use autoxide_kernel::privacy::PersonalData as _;
        let export = files.export(&tenant, Uuid::from_u128(0xada)).await.unwrap();
        let mine = &export["files"][0];
        assert_eq!((&mine["alt_text"], &mine["width"], &mine["labels"]), (&json!("Của quản lý"), &json!(60), &json!([])));
    })
    .await
    .unwrap();
}
