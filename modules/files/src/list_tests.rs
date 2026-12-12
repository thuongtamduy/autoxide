//! Test danh sách file `GET /files` và tool `files.list_files` (cả hai database): người thường chỉ thấy file của
//! mình; người có `files.manage` thấy mọi file trong khách và lọc được theo người tải lên; không sang khách khác.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use autoxide_kernel::unstable::db::SqlQueries as _;

use crate::filter::FileFilter;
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
        let error =
            files.list(&tenant, &ada, &FileFilter::by_owner(None), &page).await.unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        let error = files
            .list(&tenant, &ada, &FileFilter::by_owner(Some(Uuid::now_v7())), &page)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        assert!(
            files
                .list(&tenant, &ada, &FileFilter::by_owner(Some(ada.user_id())), &page)
                .await
                .is_ok()
        );
        // Không gắn `StepUp` (API key): không bị hỏi.
        let key = Principal::new(Uuid::now_v7(), ["files.manage".to_owned()]);
        assert!(files.list(&tenant, &key, &FileFilter::by_owner(None), &page).await.is_ok());
    })
    .await
    .unwrap();
}

// ---------------------------------------------------------------------------------------------------------------
// Đổi tên file (`PATCH /files/{id}`, tool `rename_file`) và bộ lọc danh sách.
// ---------------------------------------------------------------------------------------------------------------

/// Tải lên một file có tên và loại cho trước (loại không có chữ ký trong nội dung nên giữ nguyên loại khai); trả ID.
async fn upload_as(app: &TestApp, token: &str, name: &str, content_type: &str) -> Value {
    let (status, body) = upload_http(app, token, name, content_type, b"x").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["file"].clone()
}

async fn patch_name(
    app: &TestApp,
    token: &str,
    id: &str,
    name: &str,
    if_match: Option<&str>,
) -> autoxide_testkit::TestResponse {
    let mut request = app.patch(&format!("/api/v1/files/{id}")).token(token);
    if let Some(version) = if_match {
        request = request.header("if-match", version);
    }
    request.json(json!({ "name": name })).send().await.unwrap()
}

#[tokio::test]
async fn doi_ten_lam_sach_ten_kiem_if_match_va_quyen() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, _) = uploaded(&app, "ada").await;
        let uri = format!("/api/v1/files/{id}");
        let read = app.get(&uri).token("ada").send().await.unwrap();
        let old = read.header("etag").to_owned();
        assert!(old.starts_with('"'), "GET has an ETag: {old}");

        // Tên được làm sạch như lúc tải lên: bỏ khoảng trắng hai đầu.
        let renamed = patch_name(&app, "ada", &id, "  Báo cáo.pdf  ", Some(&old)).await;
        assert_eq!(renamed.status_code(), StatusCode::OK, "{}", renamed.text());
        assert_eq!(renamed.json()["data"]["name"], "Báo cáo.pdf");
        let current = renamed.header("etag").to_owned();
        assert_ne!(current, old);
        // Tên đi vào Content-Disposition khi tải.
        let download = app.get(&format!("{uri}/content")).token("ada").send().await.unwrap();
        assert!(
            download.header("content-disposition").contains("B%C3%A1o%20c%C3%A1o.pdf"),
            "{:?}",
            download.header("content-disposition")
        );

        // Phiên bản cũ: 412, tên không đổi.
        let stale = patch_name(&app, "ada", &id, "stale.txt", Some(&old)).await;
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED, "{}", stale.text());
        assert_eq!(stale.json()["code"], "precondition_failed");
        let read = app.get(&uri).token("ada").send().await.unwrap();
        assert_eq!(read.json()["data"]["name"], "Báo cáo.pdf");
        // Không `If-Match`: ghi đè như các PATCH khác.
        let blind = patch_name(&app, "ada", &id, "blind.txt", None).await;
        assert_eq!(blind.status_code(), StatusCode::OK, "{}", blind.text());
        // Cùng tên: không đổi gì, phiên bản giữ nguyên; `If-Match` lệch vẫn 412.
        let same = patch_name(&app, "ada", &id, "blind.txt", Some(blind.header("etag"))).await;
        assert_eq!(same.status_code(), StatusCode::OK);
        assert_eq!(same.header("etag"), blind.header("etag"));
        let same_stale = patch_name(&app, "ada", &id, "blind.txt", Some(&old)).await;
        assert_eq!(same_stale.status_code(), StatusCode::PRECONDITION_FAILED);

        // Tên hỏng: 422, gom lỗi của trường `name`.
        for bad in ["", "   ", "a/b.txt", "a\\b", "x\u{202e}fdp.exe", "tab\there", &"n".repeat(256)]
        {
            let answer = patch_name(&app, "ada", &id, bad, None).await;
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
            assert_eq!(answer.json()["errors"][0]["field"], "name", "{bad:?}");
        }
        // Trường lạ bị từ chối.
        let unknown = app
            .patch(&uri)
            .token("ada")
            .json(json!({"name": "ok.txt", "content_type": "image/png"}))
            .send()
            .await
            .unwrap();
        assert_eq!(unknown.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", unknown.text());

        // Quyền: file của người khác như không có (404); không có permission 403; quản lý đổi được; khách khác 404.
        let eve = patch_name(&app, "eve", &id, "eve.txt", None).await;
        assert_eq!(eve.status_code(), StatusCode::NOT_FOUND, "{}", eve.text());
        assert_eq!(eve.json()["code"], "files.file_not_found");
        let nobody = patch_name(&app, "nobody", &id, "x.txt", None).await;
        assert_eq!(nobody.status_code(), StatusCode::FORBIDDEN, "{}", nobody.text());
        let boss = patch_name(&app, "boss", &id, "boss.txt", None).await;
        assert_eq!(boss.status_code(), StatusCode::OK, "{}", boss.text());
        let other_tenant = patch_name(&app, "bob", &id, "bob.txt", None).await;
        assert_eq!(other_tenant.status_code(), StatusCode::NOT_FOUND);
        let other_manager = patch_name(&app, "cboss", &id, "cboss.txt", None).await;
        assert_eq!(other_manager.status_code(), StatusCode::NOT_FOUND);

        // File trong thùng rác: không đổi tên được.
        let removed = app.delete(&uri).token("ada").send().await.unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        let trashed = patch_name(&app, "ada", &id, "late.txt", None).await;
        assert_eq!(trashed.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_ten_ghi_event_cung_transaction_va_tool_dung_chung_service() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let file = upload_as(&app, "ada", "first.txt", "text/plain").await;
        let id = file["id"].as_str().unwrap().to_owned();
        let mcp = app.mcp("ada").await.unwrap();
        let call = |name: &str, arguments: Value| {
            mcp.call_tool(autoxide_testkit::tool(&format!("files.{name}"), arguments))
        };
        let renamed = call("rename_file", json!({"id": id, "name": " second.txt "})).await.unwrap();
        assert_ne!(renamed.is_error, Some(true), "{renamed:?}");
        let body = renamed.structured_content.unwrap();
        assert_eq!(body["data"]["name"], "second.txt", "{body}");
        // Tên hỏng: lỗi như REST.
        let bad = call("rename_file", json!({"id": id, "name": "a/b"})).await.unwrap();
        assert_eq!(bad.is_error, Some(true));
        // Danh sách thấy tên mới và tìm theo tên mới được; tên cũ không còn khớp.
        let (_, found) = rest(&app, "ada", "?q=second").await;
        assert_eq!(ids(&found), vec![id.clone()], "{found}");
        let (_, gone) = rest(&app, "ada", "?q=first").await;
        assert!(ids(&gone).is_empty(), "{gone}");
        // Event `files.file_updated`: trước / sau, không nội dung gì khác.
        let rows = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT name, payload FROM files_events WHERE name = 'files.file_updated'")
            .all::<(String, String)>()
            .await;
        let rows = rows.unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let payload: Value = serde_json::from_str(&rows[0].1).unwrap();
        assert_eq!(payload["before"]["name"], "first.txt");
        assert_eq!(payload["after"]["name"], "second.txt");
        assert_eq!(payload["after"]["owner_id"], file["owner_id"]);
    })
    .await
    .unwrap();
}

/// Gọi liên tiếp theo `next_cursor` (mỗi trang `limit`), trả mọi ID theo thứ tự; không ID nào lặp.
async fn all_pages(app: &TestApp, token: &str, query: &str, limit: usize) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut uri = format!("?limit={limit}{query}");
        if let Some(cursor) = &cursor {
            uri.push_str(&format!("&cursor={cursor}"));
        }
        let (status, body) = rest(app, token, &uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        for id in ids(&body) {
            assert!(!seen.contains(&id), "{uri}: {id} appears twice");
            seen.push(id);
        }
        match body["pagination"]["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => return seen,
        }
    }
}

#[tokio::test]
async fn loc_danh_sach_theo_ten_loai_ngay_tao_va_trang_thai_quet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let names = [
            ("Báo cáo doanh thu.txt", "text/plain"),
            ("cao bao.txt", "text/plain"),
            ("report.csv", "text/csv"),
            ("Báo cáo quý 2.csv", "text/csv"),
            ("data.json", "application/json"),
            ("báo cáo năm.txt", "text/plain"),
            ("notes.txt", "text/plain"),
        ];
        let mut files = Vec::new();
        for (name, kind) in names {
            files.push(upload_as(&app, "ada", name, kind).await);
            // Eve có file cùng tên: không lọt vào kết quả của Ada.
            upload_as(&app, "eve", name, kind).await;
        }
        let id = |index: usize| files[index]["id"].as_str().unwrap().to_owned();
        let newest_first = |indexes: &[usize]| -> Vec<String> {
            indexes.iter().rev().map(|index| id(*index)).collect()
        };

        // Tên: không dấu, không phân biệt hoa thường; tầng khớp tốt nhất trước, trong tầng mới nhất trước.
        for limit in [1, 2, 10] {
            let found = all_pages(&app, "ada", "&q=BAO%20cao", limit).await;
            assert_eq!(found, [vec![id(5), id(3), id(0)], vec![id(1)]].concat(), "limit {limit}");
        }
        let (_, one_word) = rest(&app, "ada", "?q=oanh").await;
        assert!(ids(&one_word).is_empty(), "`oanh` is not the start of a word: {one_word}");
        let (_, only_punctuation) = rest(&app, "ada", "?q=%2F%2F").await;
        assert!(ids(&only_punctuation).is_empty(), "{only_punctuation}");
        // `q` rỗng: không lọc.
        assert_eq!(all_pages(&app, "ada", "&q=%20", 3).await.len(), 7);

        // Loại: đúng loại, và tiền tố (`text/`, `text/*`); không phân biệt hoa thường.
        for limit in [1, 3] {
            let kind = all_pages(&app, "ada", "&content_type=text/csv", limit).await;
            assert_eq!(kind, newest_first(&[2, 3]), "limit {limit}");
            let prefix = all_pages(&app, "ada", "&content_type=text/", limit).await;
            assert_eq!(prefix, newest_first(&[0, 1, 2, 3, 5, 6]), "limit {limit}");
        }
        let star = all_pages(&app, "ada", "&content_type=TEXT/*", 2).await;
        assert_eq!(star, newest_first(&[0, 1, 2, 3, 5, 6]));
        let (_, none) = rest(&app, "ada", "?content_type=image/").await;
        assert!(ids(&none).is_empty(), "{none}");
        // `_` hợp lệ trong tên loại nhưng không phải ký tự đại diện của `LIKE`: `tex_/` không khớp `text/`.
        let (_, wild) = rest(&app, "ada", "?content_type=tex_/").await;
        assert!(ids(&wild).is_empty(), "{wild}");
        let (status, _) = rest(&app, "ada", "?content_type=te%25/").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Ngày tạo: cả hai đầu gồm giá trị biên.
        let created = |index: usize| files[index]["created_at"].as_str().unwrap().to_owned();
        let from = all_pages(&app, "ada", &format!("&created_from={}", created(4)), 2).await;
        assert_eq!(from, newest_first(&[4, 5, 6]));
        let to = all_pages(&app, "ada", &format!("&created_to={}", created(2)), 2).await;
        assert_eq!(to, newest_first(&[0, 1, 2]));
        let between = format!("&created_from={}&created_to={}", created(1), created(3));
        assert_eq!(all_pages(&app, "ada", &between, 1).await, newest_first(&[1, 2, 3]));
        let asc = all_pages(&app, "ada", &format!("{between}&order=asc"), 2).await;
        assert_eq!(asc, vec![id(1), id(2), id(3)]);

        // Trạng thái quét: không cấu hình máy quét thì mọi file là `unscanned`.
        let unscanned = all_pages(&app, "ada", "&scan_status=unscanned", 3).await;
        assert_eq!(unscanned.len(), 7);
        let (_, infected) = rest(&app, "ada", "?scan_status=infected").await;
        assert!(ids(&infected).is_empty(), "{infected}");

        // Kết hợp nhiều bộ lọc: tất cả phải khớp; `count` đếm đúng.
        let combo = "&q=bao%20cao&content_type=text/&scan_status=unscanned";
        let combined = all_pages(&app, "ada", &format!("{combo}&created_to={}", created(3)), 1).await;
        assert_eq!(combined, vec![id(3), id(0), id(1)]);
        let (_, counted) = rest(&app, "ada", "?q=bao%20cao&count=true").await;
        assert_eq!(counted["pagination"]["total"], 4, "{counted}");

        // Người quản lý: mọi người trong khách, cộng bộ lọc; `owner_id` thu hẹp thêm; khách khác không lọt vào.
        let (_, ada) = rest(&app, "boss", "?q=bao%20cao&limit=100").await;
        assert_eq!(ids(&ada).len(), 8, "{ada}");
        let owner = files[0]["owner_id"].as_str().unwrap();
        let narrowed = all_pages(&app, "boss", &format!("&q=bao%20cao&owner_id={owner}"), 2).await;
        assert_eq!(narrowed, [vec![id(5), id(3), id(0)], vec![id(1)]].concat());
        let (_, cboss) = rest(&app, "cboss", "?q=bao%20cao").await;
        assert!(ids(&cboss).is_empty(), "{cboss}");

        // Tham số hỏng: 422 gom mọi lỗi một lần (có quyền); thiếu quyền thì 403 trước.
        let (status, bad) = rest(
            &app,
            "ada",
            "?content_type=nonsense&scan_status=dirty&created_from=2026-02-01T00:00:00Z&created_to=2026-01-01T00:00:00Z",
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        let fields: Vec<&str> =
            bad["errors"].as_array().unwrap().iter().map(|e| e["field"].as_str().unwrap()).collect();
        assert_eq!(fields, ["content_type", "scan_status", "created_to"], "{bad}");
        let (status, _) = rest(&app, "ada", "?created_from=yesterday").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, denied) = rest(&app, "nobody", "?content_type=nonsense").await;
        assert_eq!((status, denied["code"].as_str()), (StatusCode::FORBIDDEN, Some("permission_denied")));

        // Tool MCP: cùng tham số, cùng kết quả.
        let (failed, via_tool) = tool(
            &app,
            "ada",
            json!({"q": "bao cao", "content_type": "text/", "limit": 2, "count": true}),
        )
        .await;
        assert!(!failed, "{via_tool}");
        assert_eq!(ids(&via_tool), vec![id(5), id(3)]);
        assert_eq!(via_tool["pagination"]["total"], 4, "{via_tool}");
        let (failed, _) = tool(&app, "ada", json!({"content_type": "nonsense"})).await;
        assert!(failed, "an invalid filter is refused");
    })
    .await
    .unwrap();
}

/// Mọi trạng thái quét lọc được (đặt thẳng vào dòng, không cần máy quét).
#[tokio::test]
async fn loc_theo_tung_trang_thai_quet_va_doi_ten_file_nhiem() {
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::pagination::PageRequest;

    use crate::entity::{FileRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING};

    TestDatabase::run(async |test| {
        let (files, database) = crate::testing::service(test, crate::testing::no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let mut by_status = Vec::new();
        for status in [SCAN_PENDING, SCAN_CLEAN, SCAN_INFECTED, SCAN_FAILED] {
            let file =
                crate::testing::upload(&files, &tenant, &ada, "a.txt", "text/plain", b"x").await;
            let transaction = tenant.db().begin_write().await.unwrap();
            transaction
                .update::<FileRow>()
                .set(FileRow::SCAN_STATUS, status.to_owned())
                .filter(FileRow::ID.eq(file.id))
                .exec()
                .await
                .unwrap();
            transaction.commit().await.unwrap();
            by_status.push((status, file.id));
        }
        for (status, id) in &by_status {
            let filter =
                FileFilter { scan_status: Some((*status).to_owned()), ..FileFilter::default() };
            let page = files
                .list(&tenant, &ada, &filter, &PageRequest::first(10, Default::default()))
                .await
                .unwrap();
            assert_eq!(
                page.data.iter().map(|file| file.id).collect::<Vec<_>>(),
                vec![*id],
                "{status}"
            );
        }
        // File bị cách ly vẫn đổi tên được (tên không đụng tới nội dung); người quét lại / xoá vẫn là người quản lý.
        let infected = by_status[2].1;
        let renamed = files.rename(&tenant, &ada, infected, "renamed.txt", None).await.unwrap();
        assert_eq!(renamed.scan_status, SCAN_INFECTED);
        assert_eq!(renamed.name, "renamed.txt");
    })
    .await
    .unwrap();
}

/// Khách đánh dấu `files.manage` là nhạy cảm: xem, đổi tên, xoá file CỦA NGƯỜI KHÁC bằng phiên cũ đòi xác nhận lại,
/// dù người gọi qua cổng nhờ `files.upload`; file của mình thì không.
#[tokio::test]
async fn file_cua_nguoi_khac_doi_xac_nhan_lai_khi_khach_danh_dau_nhay_cam() {
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::access::StepUp;

    TestDatabase::run(async |test| {
        let (files, database) = crate::testing::service(test, crate::testing::no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let step_up =
            StepUp::new(None, Duration::from_mins(15)).with_marked(["files.manage".to_owned()]);
        let eve = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let ada =
            Principal::new(Uuid::now_v7(), ["files.upload".to_owned(), "files.manage".to_owned()])
                .with_step_up(step_up);
        let theirs =
            crate::testing::upload(&files, &tenant, &eve, "e.txt", "text/plain", b"x").await;
        let mine = crate::testing::upload(&files, &tenant, &ada, "a.txt", "text/plain", b"x").await;

        let code = |error: autoxide_kernel::error::Error| error.code().to_owned();
        assert_eq!(
            code(files.get(&tenant, &ada, theirs.id).await.unwrap_err()),
            "step_up_required"
        );
        assert_eq!(
            code(files.rename(&tenant, &ada, theirs.id, "x.txt", None).await.unwrap_err()),
            "step_up_required"
        );
        assert_eq!(
            code(files.delete(&tenant, &ada, theirs.id).await.unwrap_err()),
            "step_up_required"
        );
        // File của mình: không bị hỏi.
        assert!(files.get(&tenant, &ada, mine.id).await.is_ok());
        assert!(files.rename(&tenant, &ada, mine.id, "b.txt", None).await.is_ok());
        assert!(files.delete(&tenant, &ada, mine.id).await.is_ok());
        // Người chỉ có `files.upload` vẫn thấy 404 với file của người khác, không phải lỗi xác nhận.
        let bob = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        assert_eq!(
            code(files.rename(&tenant, &bob, theirs.id, "x.txt", None).await.unwrap_err()),
            "files.file_not_found"
        );
        // Không gắn `StepUp` (API key): không bị hỏi.
        let key = Principal::new(Uuid::now_v7(), ["files.manage".to_owned()]);
        assert!(files.rename(&tenant, &key, theirs.id, "ok.txt", None).await.is_ok());
    })
    .await
    .unwrap();
}

/// Đổi tên đồng thời: không `If-Match` thì xếp hàng, mỗi event có `before` là tên thật trước lần đổi đó; cùng phiên
/// bản `If-Match` thì đúng một bên thắng, bên kia 412 kèm bản hiện tại.
#[tokio::test]
async fn doi_ten_dong_thoi_khong_ghi_event_sai_va_if_match_chi_mot_ben_thang() {
    use autoxide_kernel::access::Principal;

    TestDatabase::run(async |test| {
        let (files, database) = crate::testing::service(test, crate::testing::no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let file = crate::testing::upload(&files, &tenant, &ada, "0.txt", "text/plain", b"x").await;

        let names: Vec<String> = (1..=6).map(|n| format!("n{n}.txt")).collect();
        let renames = names.iter().map(|name| files.rename(&tenant, &ada, file.id, name, None));
        for result in futures_util::future::join_all(renames).await {
            result.unwrap();
        }
        let rows = autoxide_testkit::all_tenants(&database)
            .read()
            .sql("SELECT payload FROM files_events WHERE name = 'files.file_updated' ORDER BY id")
            .all::<(String,)>()
            .await
            .unwrap();
        assert_eq!(rows.len(), 6);
        let mut expected_before = "0.txt".to_owned();
        for (payload,) in rows {
            let payload: Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(payload["before"]["name"], expected_before.as_str(), "{payload}");
            expected_before = payload["after"]["name"].as_str().unwrap().to_owned();
        }

        let current = files.get(&tenant, &ada, file.id).await.unwrap();
        let racers = ["x.txt", "y.txt", "z.txt"]
            .map(|name| files.rename(&tenant, &ada, file.id, name, Some(current.updated_at)));
        let results = futures_util::future::join_all(racers).await;
        let wins = results.iter().filter(|result| result.is_ok()).count();
        assert_eq!(wins, 1, "{results:?}");
        for error in results.into_iter().filter_map(Result::err) {
            assert_eq!(error.code(), "precondition_failed");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn if_match_cu_tra_412_kem_ban_hien_tai_va_loi_loc_gom_chung_loi_trang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, _) = uploaded(&app, "ada").await;
        let old = app.get(&format!("/api/v1/files/{id}")).token("ada").send().await.unwrap();
        let old = old.header("etag").to_owned();
        let first = patch_name(&app, "ada", &id, "first.txt", Some(&old)).await;
        let stale = patch_name(&app, "ada", &id, "second.txt", Some(&old)).await;
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);
        assert_eq!(stale.json()["current"]["name"], "first.txt", "{}", stale.text());
        assert_eq!(stale.header("etag"), first.header("etag"));

        // Trang xin và bộ lọc cùng sai: một lỗi 422 mang cả hai.
        let (status, bad) = rest(&app, "ada", "?limit=0&content_type=nonsense").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        let fields: Vec<&str> = bad["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["field"].as_str().unwrap())
            .collect();
        assert!(fields.contains(&"limit") && fields.contains(&"content_type"), "{bad}");
    })
    .await
    .unwrap();
}
