//! Test của luồng tải lên (cả hai database): đích về máy chủ (ổ đĩa) và đích trên nơi lưu (S3 giả trong bộ nhớ) cho
//! cùng một client; một phần và nhiều phần; kiểm cỡ, SHA-256, loại thật; token; huỷ, quyền, hạn mức.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{MemoryStorage, TestDatabase};
use bytes::Bytes;
use futures_util::{StreamExt as _, TryStreamExt as _};
use serde_json::json;
use sha2::Digest as _;
use uuid::Uuid;

use super::*;
use crate::config::Limits;
use crate::service::FileService;
use crate::testing::{link_raw, no_limits, send_parts, service, service_on};

fn uploader() -> Principal {
    Principal::new(Uuid::now_v7(), ["files.upload".to_owned()])
}

fn start(name: &str, content_type: &str, content: &[u8], sha256: Option<String>) -> StartUpload {
    StartUpload {
        name: name.to_owned(),
        content_type: content_type.to_owned(),
        size: content.len() as u64,
        sha256,
    }
}

fn sha(content: &[u8]) -> String {
    hex(&sha2::Sha256::digest(content))
}

fn body(content: &[u8]) -> autoxide_kernel::unstable::storage::ByteStream {
    futures_util::stream::iter([Ok(Bytes::from(content.to_vec()))]).boxed()
}

async fn read(files: &FileService, tenant: &TenantContext, key: &str) -> Option<Vec<u8>> {
    let stored = files.store(tenant).get(key).await.unwrap()?;
    let chunks: Vec<Bytes> = stored.content.try_collect().await.unwrap();
    Some(chunks.concat())
}

async fn rows(database: &Database, table: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let rows = autoxide_testkit::all_tenants(database).read().sql(&sql).all::<(i64,)>().await;
    rows.unwrap()[0].0
}

fn first_page() -> PageRequest {
    PageRequest::first(200, Order::Asc)
}

/// Service với cỡ phần `part_bytes` (ngưỡng một phần).
fn with_parts(mut files: Arc<FileService>, part_bytes: u64) -> Arc<FileService> {
    Arc::get_mut(&mut files).unwrap().uploads.part_bytes = part_bytes;
    files
}

/// Ổ đĩa, một phần: đích là link về máy chủ (tương đối, có token); gửi nội dung, hoàn tất ngay trong lệnh; gọi lại
/// trả cùng file; nội dung ở chỗ cuối; phần tạm xoá sau (job).
#[tokio::test]
async fn mot_phan_qua_may_chu() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let content = b"hello world";
        let started =
            files.start_upload(&tenant, &ada, start("a.txt", "text/plain", content, None)).await;
        let started = started.unwrap();
        let id = started.upload.id;
        assert_eq!((started.upload.target.as_str(), started.upload.part_count), ("server", 1));
        let target = started.target.unwrap();
        assert_eq!(target.method, "PUT");
        assert!(target.url.starts_with(&format!("/api/v1/files/uploads/{id}/parts/1?token=")));
        assert_eq!(target.headers, [("content-length".to_owned(), "11".to_owned())]);

        // Chưa gửi: thiếu phần 1.
        let missing = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(missing.code(), "files.upload_incomplete");
        let raw = link_raw(&target.url);
        files.receive_part(&tenant, id, 1, &raw, body(content)).await.unwrap();
        // Gửi lại thay phần cũ.
        files.receive_part(&tenant, id, 1, &raw, body(content)).await.unwrap();
        assert_eq!(rows(&database, "files_upload_parts").await, 1);

        let done = files.complete_upload(&tenant, &ada, id).await.unwrap();
        assert_eq!(done.upload.status, "completed");
        let file = done.file.unwrap();
        assert_eq!((file.id, file.size, file.content_type.as_str()), (id, 11, "text/plain"));
        assert_eq!(file.sha256, sha(content));
        assert_eq!(read(&files, &tenant, &file.storage_key()).await.unwrap(), content);
        // Nội dung tạm xoá ngay khi xong (job xoá chỉ là dự phòng).
        let temp = files.store(&tenant).keys_with_prefix(&crate::entity::parts_prefix(id)).await;
        assert!(temp.unwrap().is_empty());
        // Gọi lại: cùng file, không làm lại.
        let again = files.complete_upload(&tenant, &ada, id).await.unwrap();
        assert_eq!(again.file.unwrap(), file);
        // Lượt đã xong không nhận nội dung nữa (link còn hạn).
        let closed = files.receive_part(&tenant, id, 1, &raw, body(content)).await.unwrap_err();
        assert_eq!(closed.code(), "files.upload_completed");
        assert_eq!(rows(&database, "files_upload_parts").await, 0);
    })
    .await
    .unwrap();
}

/// Ổ đĩa, nhiều phần: đích từng phần, gửi lộn thứ tự; hoàn tất trả `completing`, job ghép đúng thứ tự.
#[tokio::test]
async fn nhieu_phan_qua_may_chu() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let files = with_parts(files, 4);
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let content = b"0123456789";
        let input = start("a.bin", "application/octet-stream", content, Some(sha(content)));
        let started = files.start_upload(&tenant, &ada, input).await.unwrap();
        let id = started.upload.id;
        assert_eq!((started.upload.part_count, started.upload.part_size), (3, 4));
        assert!(started.target.is_none());
        let parts = files.part_targets(&tenant, &ada, id, &first_page()).await.unwrap();
        let sizes: Vec<(u64, u64, bool)> =
            parts.data.iter().map(|part| (part.number, part.size, part.received)).collect();
        assert_eq!(sizes, [(1, 4, false), (2, 4, false), (3, 2, false)]);
        // Phần 3 rồi phần 1; phần 2 còn thiếu.
        let raw = |number: usize| link_raw(&parts.data[number - 1].target.url);
        files.receive_part(&tenant, id, 3, &raw(3), body(b"89")).await.unwrap();
        files.receive_part(&tenant, id, 1, &raw(1), body(b"0123")).await.unwrap();
        let missing = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(missing.code(), "files.upload_incomplete");
        assert!(missing.message().contains("starting with part 2"), "{}", missing.message());
        files.receive_part(&tenant, id, 2, &raw(2), body(b"4567")).await.unwrap();
        let received = files.part_targets(&tenant, &ada, id, &first_page()).await.unwrap();
        assert!(received.data.iter().all(|part| part.received));

        let state = files.complete_upload(&tenant, &ada, id).await.unwrap();
        assert_eq!(state.upload.status, "completing");
        assert!(state.file.is_none());
        // Đang hoàn tất: không nhận phần, không huỷ được.
        let late = files.receive_part(&tenant, id, 2, &raw(2), body(b"4567")).await.unwrap_err();
        assert_eq!(late.code(), "files.upload_completing");
        let cancel = files.cancel_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(cancel.code(), "files.upload_completing");
        assert!(matches!(files.finish(&tenant, id).await.unwrap(), complete::Finished::Done));
        // Job chạy lại (máy chủ chết sau khi commit): không làm gì thêm.
        assert!(matches!(files.finish(&tenant, id).await.unwrap(), complete::Finished::Done));
        let done = files.upload_state(&tenant, &ada, id).await.unwrap();
        assert_eq!(done.upload.status, "completed");
        let file = done.file.unwrap();
        assert_eq!(read(&files, &tenant, &file.storage_key()).await.unwrap(), content);
        assert_eq!(rows(&database, "files_file").await, 1);
    })
    .await
    .unwrap();
}

/// Đột biến của link về máy chủ: token sửa một chữ, của phần khác, của lượt khác, của khách khác, hết hạn; thân
/// thiếu / thừa byte. Không cái nào ghi được.
#[tokio::test]
async fn token_va_co_phan_sai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let files = with_parts(files, 4);
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let content = b"01234567";
        let id = files
            .start_upload(&tenant, &ada, start("a.bin", "application/octet-stream", content, None))
            .await
            .unwrap()
            .upload
            .id;
        let parts = files.part_targets(&tenant, &ada, id, &first_page()).await.unwrap();
        let one = link_raw(&parts.data[0].target.url);
        let two = link_raw(&parts.data[1].target.url);
        let code = async |id: Uuid, number: u64, raw: &str, bytes: &[u8]| {
            files
                .receive_part(&tenant, id, number, raw, body(bytes))
                .await
                .unwrap_err()
                .code()
                .to_owned()
        };
        // Sửa một chữ số của chữ ký.
        let mut forged = one.clone();
        let last = forged.pop().unwrap();
        forged.push(if last == '0' { '1' } else { '0' });
        assert_eq!(code(id, 1, &forged, b"0123").await, "files.upload_link_invalid");
        // Kéo dài hạn mà giữ chữ ký.
        let (expires, mac) = one.split_once('-').unwrap();
        let later = format!("{}-{mac}", expires.parse::<i64>().unwrap() + 3600);
        assert_eq!(code(id, 1, &later, b"0123").await, "files.upload_link_invalid");
        // Token của phần 2 dùng cho phần 1; lượt khác; số phần ngoài khoảng; rác.
        assert_eq!(code(id, 1, &two, b"0123").await, "files.upload_link_invalid");
        assert_eq!(code(Uuid::now_v7(), 1, &one, b"0123").await, "files.upload_link_invalid");
        assert_eq!(code(id, 9, &one, b"0123").await, "files.upload_link_invalid");
        assert_eq!(code(id, 1, "x", b"0123").await, "files.upload_link_invalid");
        // Khách khác (cùng database): khoá ký riêng của khách — token của khách mặc định không mở được.
        let other = other_tenant(&database);
        let foreign = files.receive_part(&other, id, 1, &one, body(b"0123")).await.unwrap_err();
        assert_eq!(foreign.code(), "files.upload_link_invalid");
        // Khoá ký riêng từng khách: cùng lượt (cùng id) chép sang khách khác, token của khách mặc định vẫn không mở được.
        let mut copy = files.visible_upload(&tenant, &ada, id).await.unwrap();
        copy.tenant_id = autoxide_kernel::db::TenantKey::new(other.id());
        let transaction = other.db().begin_write().await.unwrap();
        transaction.insert(copy).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let foreign = files.receive_part(&other, id, 1, &one, body(b"0123")).await.unwrap_err();
        assert_eq!(foreign.code(), "files.upload_link_invalid");
        // Thân vượt cỡ: dừng đọc ngay khi vượt (đoạn sau không bao giờ được đọc), không giữ gì.
        let read_on = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = read_on.clone();
        let endless = futures_util::stream::iter([Ok(Bytes::from_static(b"01234"))])
            .chain(futures_util::stream::once(async move {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(Bytes::from_static(b"more"))
            }))
            .boxed();
        let stopped = files.receive_part(&tenant, id, 1, &one, endless).await.unwrap_err();
        assert_eq!(stopped.code(), "files.part_mismatch");
        assert!(!read_on.load(std::sync::atomic::Ordering::SeqCst), "read past the part size");
        // Thân thừa / thiếu byte: không giữ.
        let long = code(id, 1, &one, b"01234").await;
        assert_eq!(long, "files.part_mismatch");
        assert_eq!(code(id, 1, &one, b"012").await, "files.part_mismatch");
        assert_eq!(rows(&database, "files_upload_parts").await, 0);
        let leftovers = files.store(&tenant).keys_with_prefix("files-parts/").await.unwrap();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        // Link đúng thì nhận.
        files.receive_part(&tenant, id, 1, &one, body(b"0123")).await.unwrap();
    })
    .await
    .unwrap();
}

/// Link hết hạn: chữ ký đúng mà quá hạn — `files.upload_link_expired`.
#[tokio::test]
async fn link_het_han() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let id = files
            .start_upload(&tenant, &ada, start("a.txt", "text/plain", b"abc", None))
            .await
            .unwrap()
            .upload
            .id;
        let upload = files.visible_upload(&tenant, &ada, id).await.unwrap();
        let expires = autoxide_kernel::time::Timestamp::now().as_unix_seconds() - 1;
        let raw = files.signed_raw(&tenant, &upload, 1, expires).await.unwrap();
        let expired = files.receive_part(&tenant, id, 1, &raw, body(b"abc")).await.unwrap_err();
        assert_eq!(expired.code(), "files.upload_link_expired");
        assert_eq!(expired.kind(), ErrorKind::Forbidden);
    })
    .await
    .unwrap();
}

/// `files` ký và kiểm bằng khoá gốc mới `[8; 32]`, khoá gốc cũ `previous` (như `AUTOXIDE_SECRET_KEY_PREVIOUS`).
pub(crate) fn rekeyed(files: &mut Arc<FileService>, database: &Database, previous: Vec<Vec<u8>>) {
    let key = autoxide_kernel::secret::SecretKey::new(database.clone(), Some(vec![8; 32]))
        .with_previous(previous);
    Arc::get_mut(files).unwrap().links.secrets = Some(Arc::new(key));
}

/// Đổi khoá gốc (`AUTOXIDE_SECRET_KEY` mới, khoá cũ ở `AUTOXIDE_SECRET_KEY_PREVIOUS`): link cấp bằng khoá cũ vẫn gửi được
/// tới hạn; bỏ khoá cũ thì link đó thành sai.
#[tokio::test]
async fn link_cap_truoc_khi_doi_khoa_goc_van_dung_duoc() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let id = files
            .start_upload(&tenant, &ada, start("a.txt", "text/plain", b"abc", None))
            .await
            .unwrap()
            .upload
            .id;
        let upload = files.visible_upload(&tenant, &ada, id).await.unwrap();
        let expires = autoxide_kernel::time::Timestamp::now().as_unix_seconds() + 600;
        // `service` ký bằng khoá gốc `[7; 32]`.
        let raw = files.signed_raw(&tenant, &upload, 1, expires).await.unwrap();
        let mut files = files;
        rekeyed(&mut files, &database, Vec::new());
        let error = files.receive_part(&tenant, id, 1, &raw, body(b"abc")).await.unwrap_err();
        assert_eq!(error.code(), "files.upload_link_invalid");
        rekeyed(&mut files, &database, vec![vec![7; 32]]);
        files.receive_part(&tenant, id, 1, &raw, body(b"abc")).await.unwrap();
    })
    .await
    .unwrap();
}

/// S3 (giả trong bộ nhớ), một phần và nhiều phần: cùng hình dạng đích với ổ đĩa; object tạm khác chỗ cuối; phần sai
/// cỡ báo lúc hoàn tất, lượt vẫn chờ (gửi lại được).
#[tokio::test]
async fn s3_mot_phan_va_nhieu_phan() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        storage.presign(true);
        let (files, database) = service_on(test, no_limits(), storage.clone()).await;
        let files = with_parts(files, 4);
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();

        let small = b"abc";
        let input = start("a.txt", "text/plain", small, Some(sha(small)));
        let started = files.start_upload(&tenant, &ada, input).await.unwrap();
        let id = started.upload.id;
        assert_eq!(started.upload.target, "storage");
        let target = started.target.unwrap();
        assert!(target.url.starts_with(&format!("memory://files-parts/{id}/")), "{}", target.url);
        assert_ne!(target.url, format!("memory://files/{id}"), "never the final place");
        storage.put_presigned(&target.url, &b"ab"[..]);
        let short = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(short.code(), "files.part_mismatch");
        storage.put_presigned(&target.url, &small[..]);
        let file = files.complete_upload(&tenant, &ada, id).await.unwrap().file.unwrap();
        assert_eq!(storage.bytes(&format!("files/{id}")).unwrap(), &small[..]);
        assert_eq!(file.sha256, sha(small));

        let big = b"0123456789";
        let started = files
            .start_upload(&tenant, &ada, start("b.bin", "application/octet-stream", big, None))
            .await
            .unwrap();
        let id = started.upload.id;
        assert!(started.upload.multipart_id.is_some());
        assert_eq!(storage.open_multipart_uploads(), 1);
        let parts = files.part_targets(&tenant, &ada, id, &first_page()).await.unwrap();
        assert_eq!(parts.data.len(), 3);
        assert!(parts.data.iter().all(|part| part.target.url.starts_with("memory://")));
        storage.put_presigned(&parts.data[0].target.url, &big[..4]);
        storage.put_presigned(&parts.data[1].target.url, &big[4..7]);
        let missing = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(missing.code(), "files.upload_incomplete");
        storage.put_presigned(&parts.data[2].target.url, &big[8..]);
        let wrong = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(wrong.code(), "files.part_mismatch");
        storage.put_presigned(&parts.data[1].target.url, &big[4..8]);
        let received = files.part_targets(&tenant, &ada, id, &first_page()).await.unwrap();
        assert!(received.data.iter().all(|part| part.received));
        assert_eq!(
            files.complete_upload(&tenant, &ada, id).await.unwrap().upload.status,
            "completing"
        );
        files.finish(&tenant, id).await.unwrap();
        assert_eq!(storage.open_multipart_uploads(), 0);
        assert_eq!(storage.bytes(&format!("files/{id}")).unwrap(), &big[..]);
        let done = files.upload_state(&tenant, &ada, id).await.unwrap();
        assert_eq!(done.file.unwrap().size, 10);
    })
    .await
    .unwrap();
}

/// Loại thật và SHA-256: khai PNG mà gửi ELF, gửi nội dung khác SHA-256 đã khai — lượt hỏng, không có file, nội
/// dung bị xoá, chỗ giữ được trả; lượt hỏng không hoàn tất lại được.
#[tokio::test]
async fn noi_dung_sai_thi_luot_hong() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let elf = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x3e\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0rest";
        let id = files.start_upload(&tenant, &ada, start("a.png", "image/png", elf, None)).await;
        let id = id.unwrap().upload.id;
        send_parts(&files, &tenant, &ada, id, elf, None).await;
        let refused = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(refused.code(), "files.type_mismatch");
        assert!(refused.message().contains("application/x-executable"), "{}", refused.message());
        let state = files.upload_state(&tenant, &ada, id).await.unwrap();
        assert_eq!(
            (state.upload.status.as_str(), state.upload.error.as_deref()),
            ("failed", Some("files.type_mismatch"))
        );
        assert!(read(&files, &tenant, &format!("files/{id}")).await.is_none());
        assert_eq!(rows(&database, "files_file").await, 0);
        let again = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(again.code(), "files.upload_failed");

        let content = b"hello";
        let input = start("a.txt", "text/plain", content, Some(sha(b"other")));
        let id = files.start_upload(&tenant, &ada, input).await.unwrap().upload.id;
        send_parts(&files, &tenant, &ada, id, content, None).await;
        let mismatch = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(
            (mismatch.code(), mismatch.kind()),
            ("files.upload_mismatch", ErrorKind::Validation)
        );
        assert_eq!(rows(&database, "files_file").await, 0);
        // Không còn lượt nào giữ chỗ trong hạn mức.
        use autoxide_kernel::unstable::entitlement::UsageCounter as _;
        assert_eq!(crate::service::StorageCounter.count(&tenant).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Loại thật không được phép (khai loại được phép): `files.type_not_allowed` nêu loại thật.
#[tokio::test]
async fn loai_that_khong_duoc_phep() {
    TestDatabase::run(async |test| {
        let limits = Limits { max_bytes: 1024, allowed_types: Some(vec!["image/jpeg".into()]) };
        let (files, database) = service(test, limits).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
        let id = files.start_upload(&tenant, &ada, start("a.jpg", "image/jpeg", png, None)).await;
        let id = id.unwrap().upload.id;
        send_parts(&files, &tenant, &ada, id, png, None).await;
        let refused = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(
            (refused.code(), refused.kind()),
            ("files.type_not_allowed", ErrorKind::UnsupportedMediaType)
        );
        assert!(refused.message().contains("image/png"), "{}", refused.message());
    })
    .await
    .unwrap();
}

/// Quyền và cách ly: lượt của người khác như không có; người quản lý thấy và hoàn tất được; khách khác không thấy;
/// huỷ trả chỗ giữ và đẩy job xoá nội dung tạm; lượt quá hạn không hoàn tất được.
#[tokio::test]
async fn quyen_huy_va_het_han() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let (ada, bob) = (uploader(), uploader());
        let manager = Principal::new(Uuid::now_v7(), ["files.manage".to_owned()]);
        let content = b"abc";
        let id = files
            .start_upload(&tenant, &ada, start("a.txt", "text/plain", content, None))
            .await
            .unwrap()
            .upload
            .id;
        for error in [
            files.upload_state(&tenant, &bob, id).await.unwrap_err(),
            files.complete_upload(&tenant, &bob, id).await.unwrap_err(),
            files.cancel_upload(&tenant, &bob, id).await.unwrap_err(),
            files.part_targets(&tenant, &bob, id, &first_page()).await.unwrap_err(),
            files.upload_state(&other_tenant(&database), &ada, id).await.unwrap_err(),
        ] {
            assert_eq!(error.code(), "files.upload_not_found");
        }
        send_parts(&files, &tenant, &ada, id, content, None).await;
        assert_eq!(files.upload_state(&tenant, &manager, id).await.unwrap().upload.id, id);
        let done = files.complete_upload(&tenant, &manager, id).await.unwrap();
        assert_eq!(done.file.unwrap().owner_id, ada.user_id());

        let id = files
            .start_upload(&tenant, &ada, start("b.txt", "text/plain", content, None))
            .await
            .unwrap()
            .upload
            .id;
        send_parts(&files, &tenant, &ada, id, content, None).await;
        files.cancel_upload(&tenant, &ada, id).await.unwrap();
        assert_eq!(
            files.upload_state(&tenant, &ada, id).await.unwrap_err().code(),
            "files.upload_not_found"
        );
        let jobs = "SELECT COUNT(*) FROM files_jobs WHERE kind = 'files.remove_upload_content'";
        let queued =
            autoxide_testkit::all_tenants(&database).read().sql(jobs).all::<(i64,)>().await;
        assert!(queued.unwrap()[0].0 >= 1);

        let id = files
            .start_upload(&tenant, &ada, start("c.txt", "text/plain", content, None))
            .await
            .unwrap()
            .upload
            .id;
        let past = autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(1);
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<crate::entity::UploadRow>()
            .set(crate::entity::UploadRow::EXPIRES_AT, past)
            .filter(crate::entity::UploadRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let expired = files.complete_upload(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(expired.code(), "files.upload_expired");
    })
    .await
    .unwrap();
}

/// Hai lệnh hoàn tất cùng lúc: một file, một event (cả hai database).
#[tokio::test]
async fn hoan_tat_dong_thoi_mot_file() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let content = b"same";
        let id = files
            .start_upload(&tenant, &ada, start("a.txt", "text/plain", content, None))
            .await
            .unwrap()
            .upload
            .id;
        send_parts(&files, &tenant, &ada, id, content, None).await;
        let attempts: Vec<_> = (0..4)
            .map(|_| {
                let (files, tenant, ada) = (files.clone(), tenant.clone(), ada.clone());
                tokio::spawn(async move { files.complete_upload(&tenant, &ada, id).await })
            })
            .collect();
        for attempt in attempts {
            let state = attempt.await.unwrap().unwrap();
            assert!(matches!(state.upload.status.as_str(), "completed" | "completing"));
        }
        assert_eq!(rows(&database, "files_file").await, 1);
        let events = "SELECT COUNT(*) FROM files_events WHERE name = 'files.file_uploaded'";
        let count =
            autoxide_testkit::all_tenants(&database).read().sql(events).all::<(i64,)>().await;
        assert_eq!(count.unwrap()[0].0, 1);
        // Mọi lệnh đều đã trả; lệnh nhận việc làm xong trong request.
        assert_eq!(files.upload_state(&tenant, &ada, id).await.unwrap().upload.status, "completed");
    })
    .await
    .unwrap();
}

/// Tool MCP: cùng service với REST; tool bắt đầu trả đích, agent tự gửi, tool hoàn tất trả file.
#[tokio::test]
async fn tai_len_qua_tool() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        storage.presign(true);
        let (files, database) = service_on(test, no_limits(), storage.clone()).await;
        let tools = tools::all(&files);
        let tool = |name: &str| tools.iter().find(|tool| tool.name() == name).unwrap();
        let tenant = TenantContext::default_on(database);
        let ada = uploader();
        let input = json!({"name": "a.txt", "content_type": "text/plain", "size": 5});
        let started = tool("start_upload").call(tenant.clone(), ada.clone(), input).await.unwrap();
        assert_eq!(started["target"]["method"], "PUT");
        storage.put_presigned(started["target"]["url"].as_str().unwrap(), &b"hello"[..]);
        let id = json!({"id": started["id"]});
        let done =
            tool("complete_upload").call(tenant.clone(), ada.clone(), id.clone()).await.unwrap();
        assert_eq!(
            (done["status"].as_str(), done["file"]["size"].as_u64()),
            (Some("completed"), Some(5))
        );
        let again = tool("get_upload").call(tenant.clone(), ada.clone(), id.clone()).await.unwrap();
        assert_eq!(again["file"], done["file"]);
        let parts = json!({"id": started["id"]});
        let closed = tool("list_upload_parts").call(tenant, ada, parts).await.unwrap_err();
        assert_eq!(closed.code(), "files.upload_completed");
    })
    .await
    .unwrap();
}

fn other_tenant(database: &Database) -> TenantContext {
    TenantContext::new(
        autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()),
        "other",
        "Other",
        autoxide_kernel::unstable::tenancy::TenantStatus::Active,
        autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
        database.clone(),
    )
}
