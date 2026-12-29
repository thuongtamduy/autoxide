//! Test của endpoint REST `files` (xem, tải xuống, link tải, xoá) trên cả SQLite và Postgres.

use super::*;
use autoxide_kernel::time::Duration;
use autoxide_testkit::TestResponse;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, TestRequest};
use futures_util::StreamExt as _;
use serde_json::Value;

/// `ada`: người dùng có `files.upload`; `nobody`: không có permission nào. File lưu trên
/// đĩa, trong một thư mục tạm riêng; tối đa 64 byte, chỉ `text/*`.
async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .setting("AUTOXIDE_FILES_MAX_BYTES", "64")
        .setting("AUTOXIDE_FILES_ALLOWED_TYPES", "text/*")
        .user("ada", 0xada, &["files.upload"])
        .user("nobody", 0xb0b, &[])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Chạy hết job (xoá nội dung tạm của lượt đã xong…).
async fn drain(app: &TestApp) {
    while app.run_jobs().await.unwrap() > 0 {}
}

async fn send(request: TestRequest<'_>) -> (StatusCode, TestResponse, Vec<u8>) {
    let answer = request.send().await.unwrap();
    let body = answer.body().to_vec();
    (answer.status_code(), answer, body)
}

/// Tải một file lên qua luồng chung (bắt đầu → PUT tới đích → hoàn tất) với token `token`; trả trạng thái và thân
/// của lần hoàn tất (hay của bước đầu tiên hỏng).
async fn upload_as(
    app: &TestApp,
    token: &str,
    name: &str,
    content_type: &str,
    body: &[u8],
) -> (StatusCode, Value) {
    crate::testing::upload_http(app, token, name, content_type, body).await
}

async fn upload(app: &TestApp, name: &str, content_type: &str, body: &[u8]) -> (StatusCode, Value) {
    upload_as(app, "ada", name, content_type, body).await
}

fn json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[tokio::test]
async fn tai_len_roi_tai_xuong_qua_api() {
    TestDatabase::run(async |test| {
        let app = app(test).await;

        let (status, body) = upload(&app, "báo.txt", "text/plain", b"hello").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let file = body["data"]["file"].clone();
        assert_eq!((file["name"].as_str(), file["size"].as_u64()), (Some("báo.txt"), Some(5)));

        let id = file["id"].as_str().unwrap();
        let request = app.get(&format!("/api/v1/files/{id}/content")).token("ada");
        let (status, headers, content) = send(request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content, b"hello");
        assert_eq!(headers.header("content-type"), "text/plain");
        assert_eq!(headers.header("content-length"), "5");
        assert_eq!(headers.header("x-content-type-options"), "nosniff");
        assert_eq!(
            headers.header("content-security-policy"),
            autoxide_kernel::unstable::http::API_CSP
        );
        let disposition = headers.header("content-disposition");
        assert!(disposition.ends_with("filename*=UTF-8''b%C3%A1o.txt"), "{disposition}");

        // Danh sách file của chính mình có file vừa tải lên.
        let (status, _, body) = send(app.get("/api/v1/files").token("ada")).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert_eq!(json(&body)["data"][0]["id"].as_str(), Some(id));

        // Tải lại với `If-None-Match` đúng bản đang có: 304, không gửi lại nội dung.
        assert_eq!(headers.header("cache-control"), "private, no-cache");
        let etag = headers.header("etag").to_owned();
        assert!(!etag.is_empty());
        let request = app
            .get(&format!("/api/v1/files/{id}/content"))
            .token("ada")
            .header("if-none-match", &etag);
        let (status, headers, content) = send(request).await;
        assert_eq!((status, content.len()), (StatusCode::NOT_MODIFIED, 0));
        // 304 gửi lại `ETag` và `Cache-Control` như bản 200 (RFC 9110 §15.4.5).
        assert_eq!(headers.header("etag"), etag);
        assert_eq!(headers.header("cache-control"), "private, no-cache");

        // Người không có permission.
        let request = app.get(&format!("/api/v1/files/{id}")).token("nobody");
        assert_eq!(send(request).await.0, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn file_qua_lon_hay_sai_loai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let start = |body: Value| app.post("/api/v1/files/uploads").token("ada").json(body);
        // Quá cỡ, loại không nhận, tên sai: báo một lần, mọi lỗi.
        let bad = serde_json::json!({"name": "", "content_type": "application/pdf", "size": 65, "sha256": "1"});
        let answer = start(bad).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<String> = answer.json()["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(fields, ["name", "content_type", "size", "sha256"]);
        // Người không có permission.
        let ok = serde_json::json!({"name": "a.txt", "content_type": "text/plain", "size": 1});
        let answer = app.post("/api/v1/files/uploads").token("nobody").json(ok).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN);
        // Khai chữ mà gửi chương trình: loại thật không nhận, lượt hỏng.
        let (status, body) = upload(&app, "a.txt", "text/plain", &[b"\x7fELF\x02\x01\x01".as_slice(), &[0; 50]].concat()).await;
        assert_eq!((status, body["code"].as_str()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, Some("files.type_not_allowed")), "{body}");
    })
    .await
    .unwrap();
}

#[test]
fn ten_file_trong_content_disposition() {
    assert_eq!(
        autoxide_kernel::unstable::http::content_disposition(
            autoxide_kernel::http::Disposition::Attachment,
            "báo cáo \"Q1\".pdf"
        ),
        "attachment; filename=\"b_o c_o _Q1_.pdf\"; \
         filename*=UTF-8''b%C3%A1o%20c%C3%A1o%20%22Q1%22.pdf"
    );
}

/// file của khách nằm dưới tiền tố của khách ở nơi lưu (`tenants/<id>/files/…`);
/// người của khách khác không thấy; job dọn mồ côi không xoá nhầm nội dung còn dòng của đúng khách.
#[tokio::test]
async fn khoa_file_co_tien_to_khach_va_khong_ro_ri() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .tenant("b")
            .user_in("a", "ada", 0xada, &["files.upload", "files.manage"])
            .user_in("b", "bob", 0xb0b, &["files.upload", "files.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let marker = "MARKER-files-a";
        let (status, body) =
            upload_as(&app, "ada", &format!("{marker}.txt"), "text/plain", b"secret of a").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let id = body["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;

        let a = app.tenant("a").await.unwrap();
        let shared = app.api::<dyn autoxide_kernel::unstable::storage::Storage>().unwrap();
        let key = format!("tenants/{}/files/{id}", a.id().as_uuid());
        assert!(shared.get(&key).await.unwrap().is_some(), "content under the tenant's prefix");
        assert!(shared.get(&format!("files/{id}")).await.unwrap().is_none());

        let seeded = [("id", id.clone())];
        let violations = autoxide_testkit::leak_check(&app, "bob", marker, &seeded).await.unwrap();
        assert_eq!(violations, Vec::<String>::new());
        let (status, _, _) =
            send(app.get(&format!("/api/v1/files/{id}/content")).token("bob")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Một ngày sau: job dọn giữ nội dung còn dòng, xoá nội dung mồ côi.
        let orphan = format!("tenants/{}/files/{}", a.id().as_uuid(), Uuid::now_v7());
        let stream = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"x"))]).boxed();
        shared.put(&orphan, stream).await.unwrap();
        let service = FileService::new(
            shared.clone(),
            autoxide_kernel::event::Outbox::standalone("files", crate::events::all()),
            crate::config::Limits { max_bytes: 64, allowed_types: None },
        );
        let later = Timestamp::now() + Duration::from_hours(25);
        let removed =
            service.clean_orphans(&crate::testing::app_tenants(&app), later).await.unwrap();
        assert_eq!(removed, 1);
        assert!(shared.get(&key).await.unwrap().is_some());
        assert!(shared.get(&orphan).await.unwrap().is_none());
    })
    .await
    .unwrap();
}
