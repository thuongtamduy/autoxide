//! Test của `service.rs` (tách riêng: luật `raw-sql` miễn cho file test).

use super::*;
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use bytes::Bytes;
use futures_util::TryStreamExt as _;

use crate::testing::{no_limits, service};

fn uploader(id: Uuid) -> Principal {
    Principal::new(id, ["files.upload".to_owned()])
}

fn body(text: &'static str) -> ByteStream {
    futures_util::stream::iter([Ok(Bytes::from_static(text.as_bytes()))]).boxed()
}

async fn content(download: Download) -> Vec<u8> {
    let chunks: Vec<Bytes> = download.content.try_collect().await.unwrap();
    chunks.concat()
}

async fn events(database: &Database) -> Vec<String> {
    let sql = "SELECT name FROM files_events ORDER BY id";
    let rows = autoxide_testkit::all_tenants(database).read().sql(sql).all::<(String,)>().await;
    rows.unwrap().into_iter().map(|(name,)| name).collect()
}

#[tokio::test]
async fn tai_len_xem_tai_xuong_va_xoa() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());

        let file = files
            .upload(&tenant, &ada, " notes.txt ", Some("Text/Plain; charset=utf-8"), body("hello"))
            .await
            .unwrap();

        assert_eq!(file.name, "notes.txt");
        assert_eq!(file.content_type, "text/plain");
        assert_eq!(file.size, 5);
        // SHA-256 của "hello".
        assert_eq!(file.sha256, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
        assert_eq!(files.get(&tenant, &ada, file.id).await.unwrap(), file);
        let page =
            files.list(&tenant, &ada, &PageRequest::first(10, Default::default())).await.unwrap();
        assert_eq!(page.data, vec![file.clone()]);
        let download = files.download(&tenant, &ada, file.id, |_| false).await.unwrap().unwrap();
        assert_eq!(content(download).await, b"hello");
        // Client đã có đúng bản này: không mở nội dung.
        let etag = file.etag();
        let known =
            files.download(&tenant, &ada, file.id, |current| current == etag).await.unwrap();
        assert!(known.is_none());

        files.delete(&tenant, &ada, file.id).await.unwrap();
        let gone = files.get(&tenant, &ada, file.id).await.unwrap_err();
        assert_eq!(gone.code(), "files.file_not_found");
        assert!(files.storage.get(&file.storage_key()).await.unwrap().is_none());
        assert_eq!(events(&database).await, ["files.file_uploaded", "files.file_deleted"]);
    })
    .await
    .unwrap();
}

/// Xuất dữ liệu có thông tin file của người dùng; tài khoản bị xoá thì cả dòng lẫn
/// nội dung file của người đó bị xoá (nhận lại event cũng không sao).
#[tokio::test]
async fn xuat_du_lieu_va_xoa_theo_tai_khoan() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let (ada, bob) = (uploader(Uuid::now_v7()), uploader(Uuid::now_v7()));
        let mine = files.upload(&tenant, &ada, "a.txt", None, body("a")).await.unwrap();
        files.upload(&tenant, &ada, "b.txt", None, body("b")).await.unwrap();
        files.upload(&tenant, &bob, "c.txt", None, body("c")).await.unwrap();

        let exported = files.export(&tenant, ada.user_id()).await.unwrap();
        assert_eq!(exported["files"].as_array().unwrap().len(), 2);
        assert_eq!(exported["files"][0]["name"], "a.txt");

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        files.handle(&deleted).await.unwrap();
        files.handle(&deleted).await.unwrap();
        assert_eq!(
            files.export(&tenant, ada.user_id()).await.unwrap(),
            json!({"files": [], "upload_sessions": []})
        );
        assert!(files.storage.get(&mine.storage_key()).await.unwrap().is_none());
        assert_eq!(
            files.export(&tenant, bob.user_id()).await.unwrap()["files"].as_array().unwrap().len(),
            1
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_chu_file_va_nguoi_quan_ly_thay_file() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let (ada, bob) = (uploader(Uuid::now_v7()), uploader(Uuid::now_v7()));
        let manager = Principal::new(Uuid::now_v7(), ["files.manage".to_owned()]);
        let nobody = Principal::new(ada.user_id(), []);
        let file = files.upload(&tenant, &ada, "a.txt", None, body("a")).await.unwrap();
        assert_eq!(file.content_type, "application/octet-stream");

        // Người khác: như thể file không có.
        assert_eq!(
            files.get(&tenant, &bob, file.id).await.unwrap_err().code(),
            "files.file_not_found"
        );
        assert_eq!(
            files.delete(&tenant, &bob, file.id).await.unwrap_err().code(),
            "files.file_not_found"
        );
        let empty = files.list(&tenant, &bob, &PageRequest::first(10, Default::default())).await;
        assert!(empty.unwrap().data.is_empty());
        // Mất permission: kể cả file của mình cũng không.
        let denied = files.get(&tenant, &nobody, file.id).await.unwrap_err();
        assert_eq!(denied.code(), "permission_denied");
        let denied = files.upload(&tenant, &nobody, "b.txt", None, body("b")).await.unwrap_err();
        assert_eq!(denied.code(), "permission_denied");

        assert_eq!(files.get(&tenant, &manager, file.id).await.unwrap().id, file.id);
        files.delete(&tenant, &manager, file.id).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gioi_han_kich_thuoc_loai_va_ten() {
    TestDatabase::run(async |test| {
        let limits = Limits { max_bytes: 4, allowed_types: Some(vec!["image/*".into()]) };
        let (files, database) = service(test, limits).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());

        let large = files.upload(&tenant, &ada, "a.png", Some("image/png"), body("12345")).await;
        let large = large.unwrap_err();
        assert_eq!((large.kind(), large.code()), (ErrorKind::PayloadTooLarge, "files.too_large"));
        let exact = files.upload(&tenant, &ada, "b.png", Some("image/png"), body("1234")).await;
        assert_eq!(exact.unwrap().size, 4);

        let pdf = files.upload(&tenant, &ada, "a.pdf", Some("application/pdf"), body("1")).await;
        let pdf = pdf.unwrap_err();
        assert_eq!(pdf.kind(), ErrorKind::UnsupportedMediaType);
        assert!(pdf.message().contains("Allowed types: image/*"), "{}", pdf.message());
        let broken =
            files.upload(&tenant, &ada, "a.png", Some("png"), body("1")).await.unwrap_err();
        assert_eq!(broken.code(), "files.invalid_content_type");
        for name in ["", "   ", "a/b.png", "a\\b.png", "a\nb.png", &"x".repeat(256)] {
            let invalid = files.upload(&tenant, &ada, name, Some("image/png"), body("1")).await;
            assert_eq!(invalid.unwrap_err().code(), "validation_failed", "{name:?}");
        }

        // Chỉ file hợp lệ có dòng trong database.
        let page = files.list(&tenant, &ada, &PageRequest::first(10, Default::default())).await;
        assert_eq!(page.unwrap().data.len(), 1);
        assert_eq!(events(&database).await, ["files.file_uploaded"]);
    })
    .await
    .unwrap();
}

/// Nhiều request cùng xoá một file: đúng một bên xoá được — trên cả hai database.
#[tokio::test]
async fn xoa_dong_thoi_chi_mot_ben_duoc() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());
        let file = files.upload(&tenant, &ada, "a.txt", None, body("a")).await.unwrap();

        let attempts: Vec<_> = (0..5)
            .map(|_| {
                let (files, ada, tenant) = (files.clone(), ada.clone(), tenant.clone());
                tokio::spawn(async move { files.delete(&tenant, &ada, file.id).await })
            })
            .collect();
        let mut deleted = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(()) => deleted += 1,
                Err(error) => assert_eq!(error.code(), "files.file_not_found"),
            }
        }

        assert_eq!(deleted, 1);
        assert_eq!(events(&database).await, ["files.file_uploaded", "files.file_deleted"]);
    })
    .await
    .unwrap();
}
