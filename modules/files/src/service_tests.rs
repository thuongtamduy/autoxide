//! Test của `service.rs` (tách riêng: luật `raw-sql` miễn cho file test).

use super::*;
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use bytes::Bytes;
use futures_util::TryStreamExt as _;

use crate::testing::{no_limits, service, upload};

fn uploader(id: Uuid) -> Principal {
    Principal::new(id, ["files.upload".to_owned()])
}

async fn content(download: crate::downloads::Download) -> Vec<u8> {
    let chunks: Vec<Bytes> = download.content.unwrap().try_collect().await.unwrap();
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

        let file =
            upload(&files, &tenant, &ada, " notes.txt ", "Text/Plain; charset=utf-8", b"hello")
                .await;

        assert_eq!(file.name, "notes.txt");
        assert_eq!(file.content_type, "text/plain");
        assert_eq!(file.size, 5);
        // SHA-256 của "hello".
        assert_eq!(file.sha256, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
        assert_eq!(files.get(&tenant, &ada, file.id).await.unwrap(), file);
        let page = files
            .list(
                &tenant,
                &ada,
                &FileFilter::by_owner(None),
                &PageRequest::first(10, Default::default()),
            )
            .await
            .unwrap();
        assert_eq!(page.data, vec![file.clone()]);
        let download = files
            .download(&tenant, &ada, file.id, None, &crate::range::RangeRequest::default(), |_| {
                false
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(content(download).await, b"hello");
        // Client đã có đúng bản này: không mở nội dung.
        let etag = file.etag();
        let known = files
            .download(
                &tenant,
                &ada,
                file.id,
                None,
                &crate::range::RangeRequest::default(),
                |current| current == etag,
            )
            .await
            .unwrap();
        assert!(known.is_none());

        // Xoá: vào thùng rác — không xem, không tải được nữa, nội dung còn (khôi phục được).
        files.delete(&tenant, &ada, file.id).await.unwrap();
        let gone = files.get(&tenant, &ada, file.id).await.unwrap_err();
        assert_eq!(gone.code(), "files.file_not_found");
        assert!(
            files
                .download(
                    &tenant,
                    &ada,
                    file.id,
                    None,
                    &crate::range::RangeRequest::default(),
                    |_| false
                )
                .await
                .is_err()
        );
        assert!(files.storage.get(&file.storage_key()).await.unwrap().is_some());
        let first = PageRequest::first(10, Default::default());
        assert!(
            files
                .list(&tenant, &ada, &FileFilter::by_owner(None), &first)
                .await
                .unwrap()
                .data
                .is_empty()
        );
        let trash = files.list_trash(&tenant, &ada, &first).await.unwrap();
        assert_eq!(trash.data.iter().map(|file| file.id).collect::<Vec<_>>(), [file.id]);
        // Người khác không thấy, không khôi phục, không xoá vĩnh viễn được file trong thùng rác của ada.
        let bob = uploader(Uuid::now_v7());
        assert!(files.list_trash(&tenant, &bob, &first).await.unwrap().data.is_empty());
        assert_eq!(
            files.restore(&tenant, &bob, file.id).await.unwrap_err().code(),
            "files.file_not_found"
        );
        assert_eq!(
            files.purge(&tenant, &bob, file.id).await.unwrap_err().code(),
            "files.file_not_found"
        );
        // Khôi phục: tải được lại; file sống thì không xoá vĩnh viễn được.
        files.restore(&tenant, &ada, file.id).await.unwrap();
        let download = files
            .download(&tenant, &ada, file.id, None, &crate::range::RangeRequest::default(), |_| {
                false
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(content(download).await, b"hello");
        assert_eq!(
            files.purge(&tenant, &ada, file.id).await.unwrap_err().code(),
            "files.file_not_found"
        );
        // Xoá vĩnh viễn: dòng và nội dung cùng mất.
        files.delete(&tenant, &ada, file.id).await.unwrap();
        files.purge(&tenant, &ada, file.id).await.unwrap();
        assert!(files.storage.get(&file.storage_key()).await.unwrap().is_none());
        assert!(files.list_trash(&tenant, &ada, &first).await.unwrap().data.is_empty());
        assert_eq!(
            events(&database).await,
            [
                "files.file_uploaded",
                "files.file_deleted",
                "files.file_restored",
                "files.file_deleted",
                "files.file_purged"
            ]
        );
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
        let mine = upload(&files, &tenant, &ada, "a.txt", "application/octet-stream", b"a").await;
        upload(&files, &tenant, &ada, "b.txt", "application/octet-stream", b"b").await;
        upload(&files, &tenant, &bob, "c.txt", "application/octet-stream", b"c").await;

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
            json!({"files": [], "uploads": [], "share_links": []})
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
        let file = upload(&files, &tenant, &ada, "a.txt", "application/octet-stream", b"a").await;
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
        let empty = files
            .list(
                &tenant,
                &bob,
                &FileFilter::by_owner(None),
                &PageRequest::first(10, Default::default()),
            )
            .await;
        assert!(empty.unwrap().data.is_empty());
        // Mất permission: kể cả file của mình cũng không.
        let denied = files.get(&tenant, &nobody, file.id).await.unwrap_err();
        assert_eq!(denied.code(), "permission_denied");
        let input = crate::uploads::StartUpload {
            name: "b.txt".into(),
            content_type: "text/plain".into(),
            size: 1,
            sha256: None,
        };
        let denied = files.start_upload(&tenant, &nobody, input).await.unwrap_err();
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
        let start = |name: &str, content_type: &str, size: u64| crate::uploads::StartUpload {
            name: name.to_owned(),
            content_type: content_type.to_owned(),
            size,
            sha256: None,
        };
        let field = |error: Error| {
            assert_eq!(error.code(), "validation_failed");
            error.fields().iter().map(|field| field.field.clone()).collect::<Vec<_>>()
        };
        // Mọi lỗi báo một lần, trước khi giữ chỗ hay ghi gì.
        let large = files.start_upload(&tenant, &ada, start("a.png", "image/png", 5)).await;
        assert_eq!(field(large.unwrap_err()), ["size"]);
        let pdf = files.start_upload(&tenant, &ada, start("a.pdf", "application/pdf", 1)).await;
        assert_eq!(field(pdf.unwrap_err()), ["content_type"]);
        let broken = files.start_upload(&tenant, &ada, start("a.png", "png", 1)).await;
        assert_eq!(field(broken.unwrap_err()), ["content_type"]);
        for name in ["", "   ", "a/b.png", "a\\b.png", "a\nb.png", &"x".repeat(256)] {
            let invalid = files.start_upload(&tenant, &ada, start(name, "image/png", 1)).await;
            assert_eq!(field(invalid.unwrap_err()), ["name"], "{name:?}");
        }
        let all = files.start_upload(&tenant, &ada, start("", "x", 0)).await;
        assert_eq!(field(all.unwrap_err()), ["name", "content_type", "size"]);

        // Đúng giới hạn: nhận; loại ảnh không có chữ ký mà `infer` biết thì giữ loại khai.
        let exact = upload(&files, &tenant, &ada, "b.ico", "image/x-custom", b"1234").await;
        assert_eq!((exact.size, exact.content_type.as_str()), (4, "image/x-custom"));

        // Chỉ file hợp lệ có dòng trong database.
        let page = files
            .list(
                &tenant,
                &ada,
                &FileFilter::by_owner(None),
                &PageRequest::first(10, Default::default()),
            )
            .await;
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
        let file = upload(&files, &tenant, &ada, "a.txt", "application/octet-stream", b"a").await;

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

/// Job dọn thùng rác gọi `Purge`: chỉ file còn ở thùng rác và vào thùng rác trước mốc mới bị xoá vĩnh viễn (cả nội
/// dung); file trong thùng rác vẫn tính vào hạn mức dung lượng tới lúc đó; chạy lại không làm gì thêm.
#[tokio::test]
async fn job_don_thung_rac_xoa_file_qua_han_ca_noi_dung() {
    use autoxide_kernel::db::trash::Purge;
    use autoxide_kernel::unstable::entitlement::UsageCounter as _;

    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());
        let old =
            upload(&files, &tenant, &ada, "old.txt", "application/octet-stream", b"old").await;
        let live =
            upload(&files, &tenant, &ada, "live.txt", "application/octet-stream", b"live").await;
        files.delete(&tenant, &ada, old.id).await.unwrap();
        assert_eq!(StorageCounter.count(&tenant).await.unwrap(), 7, "trashed files still count");

        // Mốc trước lúc xoá: chưa quá hạn, không xoá gì.
        let before = old.created_at;
        Purge::purge(&*files, &tenant, &[old.id, live.id], before).await.unwrap();
        assert!(files.storage.get(&old.storage_key()).await.unwrap().is_some());
        let later = Timestamp::now() + autoxide_kernel::time::Duration::from_days(1);
        Purge::purge(&*files, &tenant, &[old.id, live.id], later).await.unwrap();
        Purge::purge(&*files, &tenant, &[old.id, live.id], later).await.unwrap();
        assert!(files.storage.get(&old.storage_key()).await.unwrap().is_none());
        assert!(files.storage.get(&live.storage_key()).await.unwrap().is_some());
        assert_eq!(StorageCounter.count(&tenant).await.unwrap(), 4);
        let purged =
            events(&database).await.iter().filter(|name| *name == "files.file_purged").count();
        assert_eq!(purged, 1);
    })
    .await
    .unwrap();
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::ImageBuffer::from_fn(width, height, |x, y| image::Rgb([x as u8, y as u8, 3]))
        .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

/// Xoá tài khoản: link người đó tạo (cả trên file của người khác), link của người khác trên file của người đó, ảnh thu
/// nhỏ (dòng và nội dung) đều mất; file và link của người khác thì còn. Bản xuất có link người đó tạo.
#[tokio::test]
async fn xoa_tai_khoan_xoa_link_va_anh_thu_nho() {
    TestDatabase::run(async |test| {
        let (files, database) =
            service(test, Limits { max_bytes: 1 << 20, allowed_types: None }).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let sharer = |id: Uuid| {
            Principal::new(
                id,
                ["files.upload".to_owned(), "files.share".to_owned(), "files.manage".to_owned()],
            )
        };
        let (ada, bob) = (sharer(Uuid::now_v7()), sharer(Uuid::now_v7()));
        let image = upload(&files, &tenant, &ada, "a.png", "image/png", &png(600, 400)).await;
        let theirs = upload(&files, &tenant, &bob, "b.txt", "text/plain", b"bob").await;
        files.make_variants(&tenant, image.id).await.unwrap();
        let variants =
            tenant.db().read_latest().find::<crate::entity::VariantRow>().all().await.unwrap();
        assert_eq!(variants.len(), 1, "one size (256) below the 600 px side");
        let link = |expires_at| crate::share::NewShareLink {
            expires_at: Some(expires_at),
            permanent: false,
            max_downloads: None,
        };
        let later = Timestamp::now() + autoxide_kernel::time::Duration::from_hours(1);
        // `ada` chia sẻ file của `bob`; `bob` chia sẻ file của `ada`; `bob` chia sẻ file của mình.
        files.create_share_link(&tenant, &ada, theirs.id, link(later)).await.unwrap();
        files.create_share_link(&tenant, &bob, image.id, link(later)).await.unwrap();
        let kept = files.create_share_link(&tenant, &bob, theirs.id, link(later)).await.unwrap();

        let exported = files.export(&tenant, ada.user_id()).await.unwrap();
        assert_eq!(exported["share_links"].as_array().unwrap().len(), 1);
        assert_eq!(exported["share_links"][0]["file_id"], json!(theirs.id));

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        files.handle(&deleted).await.unwrap();
        let links =
            tenant.db().read_latest().find::<crate::entity::ShareLinkRow>().all().await.unwrap();
        assert_eq!(links.iter().map(|row| row.id).collect::<Vec<_>>(), [kept.link.id]);
        assert!(
            tenant
                .db()
                .read_latest()
                .find::<crate::entity::VariantRow>()
                .all()
                .await
                .unwrap()
                .is_empty()
        );
        for variant in &variants {
            assert!(files.store(&tenant).get(&variant.storage_key()).await.unwrap().is_none());
        }
        assert!(files.get(&tenant, &bob, theirs.id).await.is_ok());
        assert_eq!(
            files.export(&tenant, ada.user_id()).await.unwrap(),
            json!({"files": [], "uploads": [], "share_links": []})
        );
    })
    .await
    .unwrap();
}

/// Job dọn mồ côi: ảnh thu nhỏ của file còn dòng (cả trong thùng rác) được giữ; của file đã mất thì bị xoá.
#[tokio::test]
async fn don_mo_coi_giu_anh_thu_nho_cua_file_con_dong() {
    TestDatabase::run(async |test| {
        let (files, database) =
            service(test, Limits { max_bytes: 1 << 20, allowed_types: None }).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let image = upload(&files, &tenant, &ada, "a.png", "image/png", &png(600, 400)).await;
        files.make_variants(&tenant, image.id).await.unwrap();
        files.delete(&tenant, &ada, image.id).await.unwrap();
        let variant = tenant
            .db()
            .read_latest()
            .find::<crate::entity::VariantRow>()
            .one()
            .await
            .unwrap()
            .unwrap();
        // Ảnh của một file không còn (ID cũ hơn 24 giờ).
        let gone = Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, 1_000_000_000, 0));
        let old = |seconds| Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, seconds, 0));
        let orphan = format!("files-variants/{gone}/256-{}", old(1_000_000_001));
        // Nội dung một dòng đã bỏ (xoá lỗi) của file còn sống: cũng mồ côi.
        let dropped = format!("files-variants/{}/256-{}", image.id, old(1_000_000_002));
        let stream = futures_util::stream::iter([Ok(Bytes::from_static(b"x"))]);
        files.storage.put(&dropped, Box::pin(stream)).await.unwrap();
        let stream = futures_util::stream::iter([Ok(Bytes::from_static(b"x"))]);
        files.storage.put(&orphan, Box::pin(stream)).await.unwrap();
        let later = Timestamp::now() + autoxide_kernel::time::Duration::from_hours(25);
        let registry =
            autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone());
        assert_eq!(files.clean_orphans(&registry, later).await.unwrap(), 2);
        assert!(files.storage.get(&orphan).await.unwrap().is_none());
        assert!(files.storage.get(&dropped).await.unwrap().is_none());
        assert!(files.storage.get(&variant.storage_key()).await.unwrap().is_some());
    })
    .await
    .unwrap();
}

/// Hai job dựng ảnh thu nhỏ cùng một file chạy cùng lúc: mỗi cỡ một dòng, nội dung của dòng còn lại tải được, hạn mức
/// (bộ đếm đối soát) chỉ tính một lần.
#[tokio::test]
async fn hai_job_anh_thu_nho_cung_luc() {
    TestDatabase::run(async |test| {
        let (files, database) =
            service(test, Limits { max_bytes: 1 << 20, allowed_types: None }).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let source = png(1200, 800);
        let image = upload(&files, &tenant, &ada, "a.png", "image/png", &source).await;
        let (first, second) = tokio::join!(
            files.make_variants(&tenant, image.id),
            files.make_variants(&tenant, image.id)
        );
        first.unwrap();
        second.unwrap();
        let rows =
            tenant.db().read_latest().find::<crate::entity::VariantRow>().all().await.unwrap();
        let mut sizes: Vec<i64> = rows.iter().map(|row| row.size).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, [256, 1024]);
        for size in [256u32, 1024] {
            let whole = crate::range::RangeRequest::default();
            let download = files
                .download(&tenant, &ada, image.id, Some(size), &whole, |_| false)
                .await
                .unwrap()
                .unwrap();
            let bytes = content(download).await;
            assert!(image::load_from_memory(&bytes).is_ok());
        }
        use autoxide_kernel::unstable::entitlement::UsageCounter as _;
        let used = crate::service::StorageCounter.count(&tenant).await.unwrap();
        let variants: i64 = rows.iter().map(|row| row.bytes).sum();
        assert_eq!(used, i64::try_from(source.len()).unwrap() + variants);
        // Chỉ nội dung của các dòng còn lại nằm ở nơi lưu.
        let keys = files.store(&tenant).keys_with_prefix("files-variants/").await.unwrap();
        assert_eq!(keys.len(), 2, "{keys:?}");
    })
    .await
    .unwrap();
}

/// Bộ đếm dung lượng dẫn tới một lần ghi (số dùng của `plans`) nên đọc bản mới nhất: file tải lên sau khi bản sao đọc
/// đã đóng băng vẫn được tính.
#[tokio::test]
async fn bo_dem_dung_luong_doc_ban_moi_nhat() {
    use autoxide_kernel::unstable::entitlement::UsageCounter as _;

    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let ada = uploader(Uuid::now_v7());
        test.freeze_reads(&database).await.unwrap();
        upload(&files, &tenant, &ada, "late.txt", "application/octet-stream", b"late").await;
        assert_eq!(StorageCounter.count(&tenant).await.unwrap(), 4);
    })
    .await
    .unwrap();
}
