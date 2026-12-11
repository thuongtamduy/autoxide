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
        // Khách `c` chung database với `a`: chỉ cột `tenant_id` tách hai bên.
        .tenant("c")
        .user_in("a", "ada", 0xada, &["files.upload"])
        .user_in("a", "eve", 0xe7e, &["files.upload"])
        .user_in("a", "boss", 0xb055, &["files.manage"])
        .user_in("a", "nobody", 0xb0d, &[])
        .user_in("b", "bob", 0xb0b, &["files.upload"])
        .user_in("c", "cat", 0xca7, &["files.upload"])
        .user_in("c", "cboss", 0xcb055, &["files.manage"])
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
    // Tool ẩn với người không có permission: gọi là lỗi giao thức, tính như bị từ chối.
    match mcp.call_tool(autoxide_testkit::tool("files.list_files", arguments)).await {
        Ok(result) => {
            (result.is_error == Some(true), result.structured_content.unwrap_or_default())
        }
        Err(_) => (true, Value::Null),
    }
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
        // Khách `b` (database riêng) và `c` (database chung với `a`): người quản lý của `a` không thấy file của họ,
        // kể cả khi nêu `owner_id` của họ; người quản lý của `c` chỉ thấy file của `c`.
        let (_, bob) = rest(&app, "bob", "").await;
        assert_eq!(ids(&bob).len(), 1);
        let (cat_file, cat) = uploaded(&app, "cat").await;
        let (_, all) = rest(&app, "boss", "").await;
        assert_eq!(ids(&all), vec![eve_file.clone(), ada_file.clone()]);
        let (_, other) = rest(&app, "boss", &format!("?owner_id={cat}")).await;
        assert!(ids(&other).is_empty(), "{other}");
        let (_, cboss) = rest(&app, "cboss", "").await;
        assert_eq!(ids(&cboss), vec![cat_file.clone()]);
        let (_, none) = rest(&app, "cboss", &format!("?owner_id={ada}")).await;
        assert!(ids(&none).is_empty(), "{none}");

        // 403 trước 422: thiếu permission thì tham số hỏng không che lỗi quyền.
        for query in ["?limit=0", "?owner_id=not-a-uuid", "?order=sideways"] {
            let (status, denied) = rest(&app, "nobody", query).await;
            assert_eq!(
                (status, denied["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("permission_denied")),
                "{query}: {denied}"
            );
        }
        // Cursor của người khác không mở rộng tầm nhìn: bộ lọc áp lại mỗi request.
        let (_, boss_page) = rest(&app, "boss", "?limit=1").await;
        let cursor = boss_page["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let (_, ada_page) = rest(&app, "ada", &format!("?cursor={cursor}")).await;
        assert!(ids(&ada_page).iter().all(|file| *file == ada_file), "{ada_page}");
        // `count=true`: đếm đúng phạm vi thấy được.
        let (_, counted) = rest(&app, "ada", "?count=true").await;
        assert_eq!(counted["pagination"]["total"], 1, "{counted}");
        let (_, counted) = rest(&app, "boss", "?count=true").await;
        assert_eq!(counted["pagination"]["total"], 2, "{counted}");

        // File trong thùng rác không còn trong danh sách, của chủ hay của người quản lý.
        let removed =
            app.delete(&format!("/api/v1/files/{ada_file}")).token("ada").send().await.unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT, "{}", removed.text());
        let (_, own) = rest(&app, "ada", "").await;
        assert!(ids(&own).is_empty(), "{own}");
        let (_, all) = rest(&app, "boss", "").await;
        assert_eq!(ids(&all), vec![eve_file.clone()]);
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
        let (failed, _) = tool(&app, "nobody", json!({"limit": 0})).await;
        assert!(failed, "no permission: refused whatever the arguments");
        let (failed, mine) =
            tool(&app, "ada", json!({"owner_id": ada, "order": "asc", "count": true})).await;
        assert!(!failed && ids(&mine) == vec![ada_file.clone()], "{mine}");
        assert_eq!(mine["pagination"]["total"], 1, "{mine}");

        let (_, all) = tool(&app, "boss", json!({})).await;
        assert_eq!(ids(&all), vec![eve_file.clone(), ada_file.clone()]);
        let (_, one) = tool(&app, "boss", json!({"owner_id": ada})).await;
        assert_eq!(ids(&one), vec![ada_file.clone()]);
    })
    .await
    .unwrap();
}

/// Khách đánh dấu `files.manage` là nhạy cảm: xem file của mọi người ở tầng service đòi xác nhận lại dù người gọi
/// qua cổng nhờ `files.upload`; xem file của mình thì không.
#[tokio::test]
async fn xem_moi_file_doi_xac_nhan_lai_khi_khach_danh_dau_nhay_cam() {
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::pagination::PageRequest;
    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::access::StepUp;

    TestDatabase::run(async |test| {
        let (files, database) = crate::testing::service(test, crate::testing::no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let step_up =
            StepUp::new(None, Duration::from_mins(15)).with_marked(["files.manage".to_owned()]);
        let both = |user: Uuid| {
            Principal::new(user, ["files.upload".to_owned(), "files.manage".to_owned()])
                .with_step_up(step_up.clone())
        };
        let ada = both(Uuid::now_v7());
        let page = PageRequest::first(10, Default::default());
        // Phiên cũ: danh sách rộng và `owner_id` của người khác bị hỏi; file của mình vẫn xem được.
        let error = files.list(&tenant, &ada, None, &page).await.unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        let error = files.list(&tenant, &ada, Some(Uuid::now_v7()), &page).await.unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        assert!(files.list(&tenant, &ada, Some(ada.user_id()), &page).await.is_ok());
        // Không gắn `StepUp` (API key): không bị hỏi.
        let key = Principal::new(Uuid::now_v7(), ["files.manage".to_owned()]);
        assert!(files.list(&tenant, &key, None, &page).await.is_ok());
    })
    .await
    .unwrap();
}
