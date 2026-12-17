//! Test của endpoint REST `files` (xem, tải xuống, link tải, xoá) trên cả SQLite và Postgres.

use super::*;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::storage::Storage as _;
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
/// người của khách khác không thấy; job dọn mồ côi (chạy trên mọi database) không xoá nhầm nội
/// dung còn dòng ở database của đúng khách.
#[tokio::test]
async fn khoa_file_co_tien_to_khach_va_khong_ro_ri() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .tenant_dedicated("b")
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

        // Một ngày sau: job dọn (ở mọi database) giữ nội dung còn dòng, xoá nội dung mồ côi.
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

/// placement có nơi lưu riêng (`autoxide placement storage`): file của khách trên đó
/// nằm ở nơi lưu riêng, không ở nơi lưu chung; đọc lại được. Job dọn mồ côi quét cả nơi lưu riêng
/// và ở mỗi nơi chỉ xét khách đang lưu file ở đó (bản sao còn sót ở nơi lưu chung để nguyên).
#[tokio::test]
async fn so_ben_xu_ly_theo_noi_luu_that_cua_khach() {
    use autoxide_kernel::privacy::DataProcessors as _;
    use autoxide_kernel::unstable::storage::{S3Location, Storage, StorageLocation};
    TestDatabase::run(async |test| {
        let root = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", root.join("shared").to_str().unwrap())
            .tenant("a")
            .tenant_dedicated("b")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let shared = app.api::<dyn Storage>().unwrap();
        let processors = crate::processors::FileProcessors::new(shared);
        let of = async |slug: &str| {
            let tenant = app.tenant(slug).await.unwrap();
            processors
                .processors(&tenant)
                .await
                .unwrap()
                .into_iter()
                .map(|item| (item.name, item.country))
                .collect::<Vec<_>>()
        };
        // Kho chung trên ổ đĩa của máy chủ: không có bên nhận.
        assert!(of("a").await.is_empty());
        // Placement của `b` lưu ở Amazon S3 (dù placement đặt ở đâu): bên nhận là Amazon S3, nước Mỹ.
        let amazon = StorageLocation::S3(S3Location::new("acme-files", "us-east-1"));
        app.set_placement_storage("b", Some(amazon), true).await.unwrap();
        assert_eq!(of("b").await, [("Amazon S3 (us-east-1)".to_owned(), Some("US".to_owned()))]);
        assert!(of("a").await.is_empty(), "the shared store is unchanged");
        // Đổi sang dịch vụ S3-compatible trong nước: bên nhận khác (tên, vùng, nước) — khai báo cũ hết hiệu lực.
        let local_cloud = StorageLocation::S3(
            S3Location::new("acme-files", "hn-1")
                .endpoint(Some("https://key:pw@s3.cloud.example.vn".to_owned()))
                .country(Some("VN".to_owned())),
        );
        app.set_placement_storage("b", Some(local_cloud), true).await.unwrap();
        assert_eq!(
            of("b").await,
            [("s3.cloud.example.vn (hn-1)".to_owned(), Some("VN".to_owned()))]
        );
        // Ổ đĩa riêng của placement: không có bên nhận.
        let disk = StorageLocation::Local { dir: root.join("own").to_str().unwrap().to_owned() };
        app.set_placement_storage("b", Some(disk), true).await.unwrap();
        assert!(of("b").await.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn placement_co_noi_luu_rieng() {
    TestDatabase::run(async |test| {
        let root = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let (dir, own_dir) = (root.join("shared"), root.join("own"));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .tenant_dedicated("b")
            .user_in("a", "ada", 0xada, &["files.upload", "files.manage"])
            .user_in("b", "bob", 0xb0b, &["files.upload", "files.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let location = autoxide_kernel::unstable::storage::StorageLocation::Local {
            dir: own_dir.to_str().unwrap().to_owned(),
        };
        // `b` đã nằm trên placement `b` (chưa có file nào): đổi nơi lưu cần `force`.
        let error = app.set_placement_storage("b", Some(location.clone()), false).await;
        assert_eq!(error.unwrap_err().code(), "tenant_placement_storage_in_use");
        app.set_placement_storage("b", Some(location), true).await.unwrap();

        let (status, body) = upload_as(&app, "bob", "x.txt", "text/plain", b"of b").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let id = body["data"]["id"].as_str().unwrap().to_owned();
        let (status, body) = upload_as(&app, "ada", "x.txt", "text/plain", b"of a").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let a_id = body["data"]["id"].as_str().unwrap().to_owned();
        drain(&app).await;

        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let shared = app.api::<dyn autoxide_kernel::unstable::storage::Storage>().unwrap();
        let own = crate::store::ObjectStorage::open(&crate::config::Backend::Local {
            dir: own_dir.clone(),
        })
        .unwrap();
        let key = format!("tenants/{}/files/{id}", b.id());
        assert!(own.get(&key).await.unwrap().is_some(), "in the placement's own storage");
        assert!(shared.get(&key).await.unwrap().is_none());
        assert!(shared.get(&format!("tenants/{}/files/{a_id}", a.id())).await.unwrap().is_some());
        let (status, _, body) =
            send(app.get(&format!("/api/v1/files/{id}/content")).token("bob")).await;
        assert_eq!((status, body.as_slice()), (StatusCode::OK, b"of b".as_slice()));

        // Mồ côi ở nơi lưu riêng (của `b`) và ở nơi lưu chung (của `a`): bị xoá. Khoá của `b` ở
        // nơi lưu chung (`b` không lưu ở đó): để nguyên.
        let put = async |storage: &dyn autoxide_kernel::unstable::storage::Storage, key: String| {
            let stream = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"x"))]).boxed();
            storage.put(&key, stream).await.unwrap()
        };
        let orphan_own = format!("tenants/{}/files/{}", b.id(), Uuid::now_v7());
        let orphan_shared = format!("tenants/{}/files/{}", a.id(), Uuid::now_v7());
        let stray = format!("tenants/{}/files/{}", b.id(), Uuid::now_v7());
        put(&own, orphan_own.clone()).await;
        put(&*shared, orphan_shared.clone()).await;
        put(&*shared, stray.clone()).await;
        let service = FileService::new(
            shared.clone(),
            autoxide_kernel::event::Outbox::standalone("files", crate::events::all()),
            crate::config::Limits { max_bytes: 64, allowed_types: None },
        );
        let later = Timestamp::now() + Duration::from_hours(25);
        assert_eq!(
            service.clean_orphans(&crate::testing::app_tenants(&app), later).await.unwrap(),
            2
        );
        assert!(own.get(&orphan_own).await.unwrap().is_none());
        assert!(own.get(&key).await.unwrap().is_some());
        assert!(shared.get(&orphan_shared).await.unwrap().is_none());
        assert!(shared.get(&stray).await.unwrap().is_some());
    })
    .await
    .unwrap();
}
