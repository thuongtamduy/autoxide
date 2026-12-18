//! Test của tải xuống (cả hai database): từng đoạn (`Range`, `If-Range`, 416) qua REST; link tải ký sẵn về máy chủ
//! (ổ đĩa) dùng không cần đăng nhập, sửa token / đổi file / đổi khách / hết hạn đều bị từ chối, file vào thùng rác thì
//! link thôi tải được; nơi lưu cấp link ký sẵn thì trả link của nơi lưu.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use uuid::Uuid;

use crate::range::RangeRequest;
use crate::testing::{no_limits, service_on, upload, upload_http};

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .tenant("a")
        .tenant_dedicated("b")
        .user_in("a", "ada", 0xada, &["files.upload"])
        .user_in("a", "eve", 0xe7e, &["files.upload"])
        .user_in("a", "nobody", 0xb0d, &[])
        .user_in("b", "bob", 0xb0b, &["files.upload", "files.manage"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Tải lên `content` với token `token`; trả ID file.
async fn uploaded(app: &TestApp, token: &str, content: &[u8]) -> String {
    let (status, body) = upload_http(app, token, "a.txt", "text/plain", content).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["file"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn tai_tung_doan_qua_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", b"0123456789").await;
        let path = format!("/api/v1/files/{id}/content");

        let whole = app.get(&path).token("ada").send().await.unwrap();
        assert_eq!(whole.status_code(), StatusCode::OK);
        assert_eq!(whole.header("accept-ranges"), "bytes");
        let etag = whole.header("etag").to_owned();

        let part = app.get(&path).token("ada").header("range", "bytes=2-4").send().await.unwrap();
        assert_eq!(part.status_code(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.body(), b"234");
        assert_eq!(part.header("content-range"), "bytes 2-4/10");
        assert_eq!(part.header("content-length"), "3");
        assert_eq!(part.header("x-content-type-options"), "nosniff");
        assert!(part.header("content-disposition").starts_with("attachment"));

        let tail = app.get(&path).token("ada").header("range", "bytes=-3").send().await.unwrap();
        assert_eq!((tail.status_code(), tail.body()), (StatusCode::PARTIAL_CONTENT, &b"789"[..]));

        // Ngoài file: 416 với `Content-Range: bytes */10`.
        let outside =
            app.get(&path).token("ada").header("range", "bytes=10-").send().await.unwrap();
        assert_eq!(outside.status_code(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(outside.header("content-range"), "bytes */10");
        assert_eq!(outside.json()["code"], "files.range_not_satisfiable");

        // Nhiều đoạn, hay `If-Range` của bản khác: cả file.
        let many =
            app.get(&path).token("ada").header("range", "bytes=0-1,4-5").send().await.unwrap();
        assert_eq!((many.status_code(), many.body()), (StatusCode::OK, &b"0123456789"[..]));
        let stale = app
            .get(&path)
            .token("ada")
            .header("range", "bytes=0-1")
            .header("if-range", "\"other\"")
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::OK);
        let same = app
            .get(&path)
            .token("ada")
            .header("range", "bytes=0-1")
            .header("if-range", &etag)
            .send()
            .await
            .unwrap();
        assert_eq!((same.status_code(), same.body()), (StatusCode::PARTIAL_CONTENT, &b"01"[..]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_tai_xuong_ve_may_chu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "ada", b"0123456789").await;
        let other = uploaded(&app, "ada", b"other file").await;
        let app = &app;
        let ask = |token: &'static str, id: &str| {
            let path = format!("/api/v1/files/{id}/download-url");
            async move { app.get(&path).token(token).send().await.unwrap() }
        };
        // Cùng quyền với tải xuống.
        assert_eq!(ask("nobody", &id).await.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(ask("eve", &id).await.status_code(), StatusCode::NOT_FOUND);
        let answer = ask("ada", &id).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let url = answer.json()["data"]["url"].as_str().unwrap().to_owned();
        assert!(url.starts_with(&format!("/api/v1/files/{id}/download?token=t")), "{url}");
        assert!(answer.json()["data"]["expires_at"].is_string());

        // Không đăng nhập: tải được, cả từng đoạn.
        let whole = app.get(&url).send().await.unwrap();
        assert_eq!((whole.status_code(), whole.body()), (StatusCode::OK, &b"0123456789"[..]));
        assert_eq!(whole.header("x-content-type-options"), "nosniff");
        let part = app.get(&url).header("range", "bytes=5-").send().await.unwrap();
        assert_eq!((part.status_code(), part.body()), (StatusCode::PARTIAL_CONTENT, &b"56789"[..]));

        // Sửa chữ ký, dùng cho file khác, hay ghép tiền tố khách khác: 403.
        let code = |answer: autoxide_testkit::TestResponse| {
            (answer.status_code(), answer.json()["code"].as_str().map(str::to_owned))
        };
        let invalid = (StatusCode::FORBIDDEN, Some("files.download_link_invalid".to_owned()));
        let last = url.chars().last().unwrap();
        let flipped = format!("{}{}", &url[..url.len() - 1], if last == '0' { '1' } else { '0' });
        assert_eq!(code(app.get(&flipped).send().await.unwrap()), invalid);
        let moved = url.replace(&id, &other);
        assert_eq!(code(app.get(&moved).send().await.unwrap()), invalid);
        let variant = url.replace("download?", "download?variant=256&");
        assert_eq!(code(app.get(&variant).send().await.unwrap()), invalid);
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let swapped = url.replace(
            &format!("t{}.", a.id().as_uuid().simple()),
            &format!("t{}.", b.id().as_uuid().simple()),
        );
        assert_ne!(swapped, url);
        assert_eq!(code(app.get(&swapped).send().await.unwrap()), invalid);
        let bare = url.replace(&format!("t{}.", a.id().as_uuid().simple()), "");
        assert_eq!(code(app.get(&bare).send().await.unwrap()), invalid);

        // File vào thùng rác: link (chưa hết hạn) thôi tải được ngay.
        let deleted = app.delete(&format!("/api/v1/files/{id}")).token("ada").send().await.unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT);
        let gone = app.get(&url).send().await.unwrap();
        assert_eq!(
            (gone.status_code(), gone.json()["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("files.file_not_found"))
        );
    })
    .await
    .unwrap();
}

/// Link hết hạn: chữ ký đúng mà quá hạn thì `files.download_link_expired`. Nơi lưu cấp được link ký sẵn: trả link của
/// nơi lưu, không phải của máy chủ.
#[tokio::test]
async fn link_het_han_va_link_cua_noi_luu() {
    TestDatabase::run(async |test| {
        let memory = Arc::new(MemoryStorage::new());
        let (files, database) = service_on(test, no_limits(), memory.clone()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database);
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let file = upload(&files, &tenant, &ada, "a.txt", "text/plain", b"hello").await;

        let past = autoxide_kernel::time::Timestamp::now().as_unix_seconds() - 1;
        let raw = files.signed_download_raw(&tenant, file.id, None, past).await.unwrap();
        let whole = RangeRequest::default();
        let error = files
            .download_by_link(&tenant, file.id, None, &raw, &whole, |_| false)
            .await
            .err()
            .unwrap();
        assert_eq!(error.code(), "files.download_link_expired");
        let future = past + 600;
        let raw = files.signed_download_raw(&tenant, file.id, None, future).await.unwrap();
        let download =
            files.download_by_link(&tenant, file.id, None, &raw, &whole, |_| false).await;
        assert!(download.unwrap().unwrap().content.is_some());

        memory.presign(true);
        let link = files.download_url(&tenant, &ada, file.id, None).await.unwrap();
        assert!(link.url.starts_with("memory://files/"), "{}", link.url);
        assert!(link.expires_at > autoxide_kernel::time::Timestamp::now());
        // Chưa có ảnh thu nhỏ cỡ này.
        let missing = files.download_url(&tenant, &ada, file.id, Some(256)).await.err().unwrap();
        assert_eq!(missing.code(), "files.variant_not_found");
    })
    .await
    .unwrap();
}

/// Đổi khoá gốc (khoá cũ ở `AUTOXIDE_SECRET_KEY_PREVIOUS`): link tải xuống cấp bằng khoá cũ vẫn tải được tới hạn; bỏ
/// khoá cũ thì link đó thành sai.
#[tokio::test]
async fn link_tai_xuong_cap_truoc_khi_doi_khoa_goc() {
    TestDatabase::run(async |test| {
        let (files, database) = service_on(test, no_limits(), Arc::new(MemoryStorage::new())).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let file = upload(&files, &tenant, &ada, "a.txt", "text/plain", b"hello").await;
        let expires = autoxide_kernel::time::Timestamp::now().as_unix_seconds() + 600;
        let raw = files.signed_download_raw(&tenant, file.id, None, expires).await.unwrap();
        let whole = RangeRequest::default();
        let mut files = files;
        crate::uploads::tests::rekeyed(&mut files, &database, Vec::new());
        let error =
            files.download_by_link(&tenant, file.id, None, &raw, &whole, |_| false).await.err();
        assert_eq!(error.unwrap().code(), "files.download_link_invalid");
        crate::uploads::tests::rekeyed(&mut files, &database, vec![vec![7; 32]]);
        let download =
            files.download_by_link(&tenant, file.id, None, &raw, &whole, |_| false).await;
        assert!(download.unwrap().unwrap().content.is_some());
    })
    .await
    .unwrap();
}

/// Xoá mọi file thường dưới `dir` (nội dung đã lưu), giữ thư mục.
fn wipe_contents(dir: &std::path::Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            wipe_contents(&path);
        } else {
            std::fs::remove_file(&path).unwrap();
        }
    }
}

/// `HEAD` trên `/content` và trên link tải chỉ trả header (cỡ, loại, ETag), không mở nội dung ở nơi lưu (với S3, mở là
/// một lần GET tính tiền): nội dung biến mất khỏi nơi lưu thì `HEAD` vẫn trả header, còn `GET` mới lỗi.
#[tokio::test]
async fn head_chi_tra_header_khong_mo_noi_dung() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .user_in("a", "ada", 0xada, &["files.upload"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let id = uploaded(&app, "ada", b"0123456789").await;
        let content = format!("/api/v1/files/{id}/content");
        let answer = app.get(&format!("/api/v1/files/{id}/download-url")).token("ada").send();
        let link = answer.await.unwrap().json()["data"]["url"].as_str().unwrap().to_owned();
        wipe_contents(&dir);

        let head = |path: String| {
            let app = &app;
            async move {
                app.request(autoxide_testkit::http::Method::HEAD, &path)
                    .token("ada")
                    .send()
                    .await
                    .unwrap()
            }
        };
        for path in [content.clone(), link.clone()] {
            let answer = head(path.clone()).await;
            assert_eq!(answer.status_code(), StatusCode::OK, "{path}: {}", answer.text());
            assert!(answer.body().is_empty(), "{path}");
            assert_eq!(answer.header("content-length"), "10", "{path}");
            assert!(!answer.header("etag").is_empty(), "{path}");
        }
        let whole = app.get(&content).token("ada").send().await.unwrap();
        assert_eq!(whole.status_code(), StatusCode::INTERNAL_SERVER_ERROR);
    })
    .await
    .unwrap();
}
