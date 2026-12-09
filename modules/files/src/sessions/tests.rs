//! Test của upload session, trên cả hai database: nơi lưu giả trong bộ nhớ (nhìn thấy từng khoá), ổ đĩa, và S3
//! thật khi `TEST_S3_ENDPOINT` được đặt (gate luôn đặt, dùng moto). Job (hoàn tất, xoá nội dung phần) chạy bằng chính
//! handler của nó; test qua REST (`http_tests.rs`) chạy chúng bằng worker thật.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::pagination::PageRequest;
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::storage::{ByteStream, Storage, TenantStorage};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::{MemoryStorage, TestDatabase};
use bytes::Bytes;
use futures_util::TryStreamExt as _;
use serde_json::json;
use sha2::Sha256;
use uuid::Uuid;

use super::*;
use crate::service::FileRecord;
use crate::testing::{no_limits, service, service_on};

const CONTENT: &[u8] = b"hello world";

/// Trang mặc định của danh sách phần (theo số thứ tự tăng dần), như REST.
fn ascending() -> PageRequest {
    PageRequest::try_from(autoxide_kernel::pagination::NaturalOrderPageQuery::new(None, None, None))
        .unwrap()
}

fn uploader() -> Principal {
    Principal::new(Uuid::now_v7(), ["files.upload".to_owned()])
}

fn sha(content: &[u8]) -> String {
    hex(&Sha256::digest(content))
}

fn body(content: &[u8]) -> ByteStream {
    futures_util::stream::iter([Ok(Bytes::copy_from_slice(content))]).boxed()
}

/// `hello world` thành ba phần 4 + 4 + 3 byte.
fn request(sha256: Option<String>) -> NewSession {
    NewSession {
        name: "hello.txt".to_owned(),
        content_type: "text/plain".to_owned(),
        size: CONTENT.len() as u64,
        part_size: Some(4),
        sha256,
    }
}

fn part(number: u64) -> &'static [u8] {
    let start = (number as usize - 1) * 4;
    &CONTENT[start..(start + 4).min(CONTENT.len())]
}

async fn put(
    files: &FileService,
    tenant: &TenantContext,
    who: &Principal,
    id: Uuid,
    number: u64,
) -> Result<PartRow, Error> {
    let content = part(number);
    files.put_part(tenant, who, id, number, &sha(content), body(content)).await
}

async fn put_all(files: &FileService, tenant: &TenantContext, who: &Principal, id: Uuid) {
    for number in 1..=3 {
        put(files, tenant, who, id, number).await.unwrap();
    }
}

async fn count(database: &Database, sql: &str) -> i64 {
    let rows = autoxide_testkit::all_tenants(database).read().sql(sql).all::<(i64,)>().await;
    rows.unwrap()[0].0
}

async fn jobs(database: &Database, kind: &str) -> i64 {
    count(database, &format!("SELECT COUNT(*) FROM files_jobs WHERE kind = '{kind}'")).await
}

async fn memory(test: &TestDatabase) -> (Arc<FileService>, Arc<MemoryStorage>, Database) {
    let storage = Arc::new(MemoryStorage::new());
    let (files, database) = service_on(test, no_limits(), storage.clone()).await;
    (files, storage, database)
}

async fn read(files: &FileService, tenant: &TenantContext, who: &Principal, id: Uuid) -> Vec<u8> {
    let download = files.download(tenant, who, id, |_| false).await.unwrap().unwrap();
    let chunks: Vec<Bytes> = download.content.try_collect().await.unwrap();
    chunks.concat()
}

/// Job xoá nội dung phần của phiên `id`, chạy bằng handler thật.
async fn run_remove_parts(files: &Arc<FileService>, tenant: &TenantContext, id: Uuid) {
    let job = JobContext::for_tenant(tenant.clone(), REMOVE_PARTS, json!({"session_id": id}), 1);
    RemoveParts { service: files.clone() }.run(&job).await.unwrap();
}

/// Job hoàn tất phiên `id`, chạy bằng handler thật.
async fn run_completion(
    files: &Arc<FileService>,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<(), Error> {
    let job =
        JobContext::for_tenant(tenant.clone(), COMPLETE_SESSION, json!({"session_id": id}), 1);
    CompleteSession { service: files.clone() }.run(&job).await
}

/// Xin hoàn tất, chạy job, trả file.
async fn complete(
    files: &Arc<FileService>,
    tenant: &TenantContext,
    who: &Principal,
    id: Uuid,
) -> FileRecord {
    let state = files.request_completion(tenant, who, id).await.unwrap();
    assert_eq!(state.session.status, "completing");
    run_completion(files, tenant, id).await.unwrap();
    let state = files.session(tenant, who, id).await.unwrap();
    assert_eq!(state.session.status, "completed", "{:?}", state.session.error);
    files.get(tenant, who, state.session.file_id.unwrap()).await.unwrap()
}

async fn set_expiry(tenant: &TenantContext, id: Uuid, at: Timestamp) {
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<SessionRow>()
        .set(SessionRow::EXPIRES_AT, at)
        .filter(SessionRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Trọn một lượt: phần gửi lệch thứ tự, hỏi tiến độ, xin hoàn tất (phiên đứng yên: không nhận phần, không huỷ),
/// job tạo file đúng nội dung, cùng ID với phiên; xin lại không đẩy job mới; job chạy lại không tạo thêm; job xoá
/// nội dung phần dọn sạch.
#[tokio::test]
async fn gui_tung_phan_roi_hoan_tat() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let started =
            files.start_session(&tenant, &ada, request(Some(sha(CONTENT)))).await.unwrap();
        let id = started.session.id;
        assert_eq!((started.session.part_count, started.session.part_size), (3, 4));

        put(&files, &tenant, &ada, id, 3).await.unwrap();
        put(&files, &tenant, &ada, id, 1).await.unwrap();
        let state = files.session(&tenant, &ada, id).await.unwrap();
        assert_eq!((state.received_parts, state.received_bytes), (2, 7));
        let page = files.parts(&tenant, &ada, id, &ascending()).await.unwrap();
        let numbers: Vec<i64> = page.data.iter().map(|part| part.number).collect();
        assert_eq!(numbers, [1, 3]);
        let missing = files.request_completion(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(
            (missing.kind(), missing.code()),
            (ErrorKind::Conflict, "files.upload_session_incomplete")
        );
        assert!(missing.message().contains("part 2"), "{}", missing.message());
        assert_eq!(jobs(&database, COMPLETE_SESSION).await, 0);

        put(&files, &tenant, &ada, id, 2).await.unwrap();
        let state = files.request_completion(&tenant, &ada, id).await.unwrap();
        assert_eq!(state.session.status, "completing");
        let again = files.request_completion(&tenant, &ada, id).await.unwrap();
        assert_eq!(again.session.status, "completing");
        assert_eq!(jobs(&database, COMPLETE_SESSION).await, 1);
        let frozen = put(&files, &tenant, &ada, id, 1).await.unwrap_err();
        assert_eq!(frozen.code(), "files.upload_session_completing");
        let frozen = files.cancel_session(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(frozen.code(), "files.upload_session_completing");

        run_completion(&files, &tenant, id).await.unwrap();
        let state = files.request_completion(&tenant, &ada, id).await.unwrap();
        assert_eq!((state.session.status.as_str(), state.session.file_id), ("completed", Some(id)));
        let file = files.get(&tenant, &ada, id).await.unwrap();
        assert_eq!(
            (file.name.as_str(), file.size, file.owner_id),
            ("hello.txt", 11, ada.user_id())
        );
        assert_eq!(file.sha256, sha(CONTENT));
        assert_eq!(read(&files, &tenant, &ada, id).await, CONTENT);
        // Job chạy lại (máy chủ chết sau commit): không làm gì thêm.
        run_completion(&files, &tenant, id).await.unwrap();
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 1);
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_events").await, 1);
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_parts").await, 0);

        assert_eq!(jobs(&database, REMOVE_PARTS).await, 1);
        assert_eq!(storage.keys_with_prefix("files-parts/").await.unwrap().len(), 3);
        run_remove_parts(&files, &tenant, id).await;
        assert!(storage.keys_with_prefix("files-parts/").await.unwrap().is_empty());
        assert_eq!(storage.keys_with_prefix("files/").await.unwrap(), [format!("files/{id}")]);
        let closed = put(&files, &tenant, &ada, id, 1).await.unwrap_err();
        assert_eq!(closed.code(), "files.upload_session_completed");
        let closed = files.cancel_session(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(closed.code(), "files.upload_session_completed");
    })
    .await
    .unwrap();
}

/// Rớt mạng giữa một phần: phần đó không được giữ (không dòng, không nội dung); gửi lại thì nhận; gửi lại một phần
/// đã có thì thay nó, nội dung cũ bị xoá.
#[tokio::test]
async fn rot_mang_giua_phan_thi_gui_lai() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let id = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &ada, id, 1).await.unwrap();

        let cut: ByteStream = futures_util::stream::iter([
            Ok(Bytes::from_static(b"o w")),
            Err(Error::bad_request("files.upload_interrupted", "cut")),
        ])
        .boxed();
        let error = files.put_part(&tenant, &ada, id, 2, &sha(part(2)), cut).await.unwrap_err();
        assert_eq!(error.code(), "files.upload_interrupted");
        assert_eq!(files.session(&tenant, &ada, id).await.unwrap().received_parts, 1);
        assert_eq!(storage.keys_with_prefix("files-parts/").await.unwrap().len(), 1);

        put(&files, &tenant, &ada, id, 2).await.unwrap();
        put(&files, &tenant, &ada, id, 3).await.unwrap();
        put(&files, &tenant, &ada, id, 2).await.unwrap();
        assert_eq!(storage.keys_with_prefix("files-parts/").await.unwrap().len(), 3);
        let file = complete(&files, &tenant, &ada, id).await;
        assert_eq!(read(&files, &tenant, &ada, file.id).await, CONTENT);
    })
    .await
    .unwrap();
}

/// Đầu vào sai báo mọi lỗi một lần; phần sai cỡ, sai SHA-256 hay quá cỡ không được giữ; SHA-256 cả file sai thì job
/// không tạo file, phiên quay lại `pending` kèm `error`, phần còn nguyên để gửi lại.
#[tokio::test]
async fn kiem_dau_vao_va_noi_dung() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();

        let bad = NewSession {
            name: "a/b".to_owned(),
            content_type: "pdf".to_owned(),
            size: 0,
            part_size: Some(0),
            sha256: Some("abc".to_owned()),
        };
        let error = files.start_session(&tenant, &ada, bad.clone()).await.unwrap_err();
        let fields: Vec<&str> = error.fields().iter().map(|field| field.field.as_str()).collect();
        assert_eq!(fields, ["name", "content_type", "size", "part_size", "sha256"]);
        let nobody = Principal::new(Uuid::now_v7(), []);
        let denied = files.start_session(&tenant, &nobody, bad).await.unwrap_err();
        assert_eq!(denied.code(), "permission_denied");
        let many = NewSession { size: 10_001, part_size: Some(1), ..request(None) };
        let error = files.start_session(&tenant, &ada, many).await.unwrap_err();
        assert_eq!(error.fields()[0].field, "part_size");
        let chosen = NewSession { part_size: None, ..request(None) };
        let chosen = files.start_session(&tenant, &ada, chosen).await.unwrap();
        assert_eq!((chosen.session.part_size, chosen.session.part_count), (8 * 1024 * 1024, 1));

        let id = files
            .start_session(&tenant, &ada, request(Some(sha(b"other"))))
            .await
            .unwrap()
            .session
            .id;
        let error = files.put_part(&tenant, &ada, id, 4, "nope", body(b"x")).await.unwrap_err();
        let fields: Vec<&str> = error.fields().iter().map(|field| field.field.as_str()).collect();
        assert_eq!(fields, ["number", "sha256"]);
        for (number, content, declared) in [
            (1, &b"hel"[..], sha(b"hel")),
            (1, &b"hell"[..], sha(b"help")),
            (3, &b"rld!"[..], sha(b"rld!")),
            (3, &b"rld!!!!!!"[..], sha(b"rld!!!!!!")),
        ] {
            let error = files.put_part(&tenant, &ada, id, number, &declared, body(content)).await;
            let error = error.unwrap_err();
            assert_eq!(
                (error.kind(), error.code()),
                (ErrorKind::Validation, "files.part_mismatch")
            );
        }
        assert!(storage.keys_with_prefix("files-parts/").await.unwrap().is_empty());

        put_all(&files, &tenant, &ada, id).await;
        files.request_completion(&tenant, &ada, id).await.unwrap();
        run_completion(&files, &tenant, id).await.unwrap();
        let state = files.session(&tenant, &ada, id).await.unwrap();
        assert_eq!(
            (state.session.status.as_str(), state.session.error.as_deref()),
            ("pending", Some("files.upload_session_mismatch"))
        );
        assert_eq!(state.received_parts, 3);
        assert!(storage.keys_with_prefix("files/").await.unwrap().is_empty());
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 0);
        // Gửi lại một phần được (phiên `pending` lại); xin hoàn tất lần nữa xoá `error`.
        put(&files, &tenant, &ada, id, 1).await.unwrap();
        let state = files.request_completion(&tenant, &ada, id).await.unwrap();
        assert_eq!((state.session.status.as_str(), state.session.error), ("completing", None));
    })
    .await
    .unwrap();
}

/// Phiên của người khác như không có; người quản lý thấy và hoàn tất được (file của người bắt đầu phiên); khách
/// khác không thấy; nội dung phần của khách khác nằm dưới tiền tố của khách đó.
#[tokio::test]
async fn cach_ly_nguoi_dung_va_khach() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let other = other_tenant(&database);
        let (ada, bob) = (uploader(), uploader());
        let id = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &ada, id, 1).await.unwrap();

        for (who, place) in [(&bob, &tenant), (&ada, &other)] {
            let hidden = files.session(place, who, id).await.unwrap_err();
            assert_eq!(hidden.code(), "files.upload_session_not_found");
            let hidden = put(&files, place, who, id, 2).await.unwrap_err();
            assert_eq!(hidden.code(), "files.upload_session_not_found");
            let page = files.parts(place, who, id, &ascending()).await.unwrap_err();
            assert_eq!(page.code(), "files.upload_session_not_found");
            let hidden = files.request_completion(place, who, id).await.unwrap_err();
            assert_eq!(hidden.code(), "files.upload_session_not_found");
            let hidden = files.cancel_session(place, who, id).await.unwrap_err();
            assert_eq!(hidden.code(), "files.upload_session_not_found");
        }
        // Job hoàn tất chạy cho khách khác không đụng phiên của khách này.
        run_completion(&files, &other, id).await.unwrap();
        let theirs = files.start_session(&other, &bob, request(None)).await.unwrap().session.id;
        put(&files, &other, &bob, theirs, 1).await.unwrap();
        let prefix = format!("tenants/{}/files-parts/{theirs}/", other.id().as_uuid());
        assert_eq!(storage.keys_with_prefix(&prefix).await.unwrap().len(), 1);

        let manager = Principal::new(Uuid::now_v7(), ["files.manage".to_owned()]);
        assert_eq!(files.session(&tenant, &manager, id).await.unwrap().received_parts, 1);
        put(&files, &tenant, &manager, id, 2).await.unwrap();
        put(&files, &tenant, &manager, id, 3).await.unwrap();
        let file = complete(&files, &tenant, &manager, id).await;
        assert_eq!(file.owner_id, ada.user_id());

        files.cancel_session(&other, &bob, theirs).await.unwrap();
        run_remove_parts(&files, &other, theirs).await;
        let store = TenantStorage::new(storage.clone(), &other);
        assert!(store.keys_with_prefix("files-parts/").await.unwrap().is_empty());
        let gone = files.session(&other, &bob, theirs).await.unwrap_err();
        assert_eq!(gone.code(), "files.upload_session_not_found");
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_parts").await, 0);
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

/// Ghi đồng thời: hai lần gửi cùng một phần chỉ để lại một phần; nhiều phần song song đều được nhận; hai lệnh xin
/// hoàn tất cùng lúc chỉ đẩy một job; hai lượt chạy của job cùng lúc chỉ tạo một file, một event.
#[tokio::test]
async fn ghi_dong_thoi() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        for round in 1..=3 {
            let id = files
                .start_session(&tenant, &ada, request(Some(sha(CONTENT))))
                .await
                .unwrap()
                .session
                .id;
            let (first, second, third, again) = tokio::join!(
                put(&files, &tenant, &ada, id, 1),
                put(&files, &tenant, &ada, id, 2),
                put(&files, &tenant, &ada, id, 3),
                put(&files, &tenant, &ada, id, 1),
            );
            for result in [first, second, third, again] {
                result.unwrap();
            }
            let state = files.session(&tenant, &ada, id).await.unwrap();
            assert_eq!((state.received_parts, state.received_bytes), (3, 11));
            let prefix = format!("files-parts/{id}/");
            assert_eq!(storage.keys_with_prefix(&prefix).await.unwrap().len(), 3);

            let (one, two) = tokio::join!(
                files.request_completion(&tenant, &ada, id),
                files.request_completion(&tenant, &ada, id),
            );
            assert_eq!(one.unwrap().session.status, "completing");
            assert_eq!(two.unwrap().session.status, "completing");
            assert_eq!(jobs(&database, COMPLETE_SESSION).await, round);
            let (one, two) = tokio::join!(
                run_completion(&files, &tenant, id),
                run_completion(&files, &tenant, id)
            );
            one.unwrap();
            two.unwrap();
            assert_eq!(read(&files, &tenant, &ada, id).await, CONTENT);
        }
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 3);
        assert_eq!(storage.keys_with_prefix("files/").await.unwrap().len(), 3);
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_events").await, 3);
    })
    .await
    .unwrap();
}

/// Phiên quá hạn: không nhận phần, không hoàn tất; job dọn xoá phiên, đẩy job xoá nội dung, chạy lại không sao;
/// phiên đã xong giữ file, dòng của nó bị xoá sau một tuần. Mỗi phần gia hạn phiên, nhưng không quá
/// `LIFETIME_FACTOR` lần hạn kể từ lúc tạo.
#[tokio::test]
async fn phien_het_han_duoc_don() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let registry = DatabaseRegistry::single(database.clone());
        let ada = uploader();
        let abandoned = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &ada, abandoned, 1).await.unwrap();
        let done = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put_all(&files, &tenant, &ada, done).await;
        let file = complete(&files, &tenant, &ada, done).await;
        let purge = async |at: Timestamp| {
            files
                .purge_sessions(&registry, autoxide_testkit::all_tenants(&database), at)
                .await
                .unwrap()
        };
        assert_eq!(purge(Timestamp::now()).await, 0);

        set_expiry(&tenant, abandoned, Timestamp::now() - Duration::from_hours(1)).await;
        let late = put(&files, &tenant, &ada, abandoned, 2).await.unwrap_err();
        assert_eq!(late.code(), "files.upload_session_expired");
        let late = files.request_completion(&tenant, &ada, abandoned).await.unwrap_err();
        assert_eq!(late.code(), "files.upload_session_expired");

        assert_eq!(purge(Timestamp::now()).await, 1);
        assert_eq!(purge(Timestamp::now()).await, 0);
        let gone = files.session(&tenant, &ada, abandoned).await.unwrap_err();
        assert_eq!(gone.code(), "files.upload_session_not_found");
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_parts").await, 0);
        run_remove_parts(&files, &tenant, abandoned).await;
        assert!(
            storage
                .keys_with_prefix(&format!("files-parts/{abandoned}/"))
                .await
                .unwrap()
                .is_empty()
        );

        let week = Timestamp::now() + Duration::from_hours(24 * 9);
        purge(week).await;
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_sessions").await, 0);
        assert!(files.get(&tenant, &ada, file.id).await.is_ok());

        // Trần sống: phiên tạo từ 6,5 lần hạn trước chỉ được gia hạn tới 7 lần hạn kể từ lúc tạo.
        let ttl = files.sessions.ttl;
        let old = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        let created_at = Timestamp::now() - Duration::from_micros(ttl.as_micros() * 13 / 2);
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<SessionRow>()
            .set(SessionRow::CREATED_AT, created_at)
            .filter(SessionRow::ID.eq(old))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        put(&files, &tenant, &ada, old, 1).await.unwrap();
        let state = files.session(&tenant, &ada, old).await.unwrap();
        assert_eq!(
            state.session.expires_at,
            created_at + ttl.checked_mul(LIFETIME_FACTOR).unwrap()
        );
        assert!(state.session.expires_at < Timestamp::now() + ttl);
    })
    .await
    .unwrap();
}

/// Job dọn không kẹt: hơn một lô phiên quá hạn của một khách không mở được đứng đầu hàng vẫn để job đi tới phiên
/// của khách khác phía sau.
#[tokio::test]
async fn don_khong_ket_sau_khach_loi() {
    TestDatabase::run(async |test| {
        let (files, _storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        // Sổ chỉ biết khách mặc định: khách `other` không mở được.
        let registry = DatabaseRegistry::single(database.clone());
        let other = other_tenant(&database);
        let ada = uploader();
        let early = Timestamp::now() - Duration::from_hours(2);
        for _ in 0..101 {
            let id = files.start_session(&other, &ada, request(None)).await.unwrap().session.id;
            set_expiry(&other, id, early).await;
        }
        let ours = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        set_expiry(&tenant, ours, Timestamp::now() - Duration::from_hours(1)).await;
        let removed = files
            .purge_sessions(&registry, autoxide_testkit::all_tenants(&database), Timestamp::now())
            .await
            .unwrap();
        assert_eq!(removed, 1);
        assert!(files.session(&tenant, &ada, ours).await.is_err());
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_sessions").await, 101);
    })
    .await
    .unwrap();
}

/// Lỗi nơi lưu khi nối: job trả lỗi (hàng đợi thử lại), phiên vẫn `completing`; hết lượt (`gave_up`) thì `failed`:
/// dòng phần xoá, job xoá nội dung đẩy đi, không nhận phần, không hoàn tất lại. Phiên `completing` quá hạn hoàn tất
/// (máy chủ chết đúng lúc bỏ cuộc) thì job dọn đánh dấu `failed`.
#[tokio::test]
async fn hoan_tat_hong_han_thanh_failed() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let registry = DatabaseRegistry::single(database.clone());
        let ada = uploader();
        let id = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put_all(&files, &tenant, &ada, id).await;
        let first = files.parts(&tenant, &ada, id, &ascending()).await.unwrap().data[0].id;
        files.request_completion(&tenant, &ada, id).await.unwrap();
        storage.delete(&crate::entity::part_key(id, first)).await.unwrap();
        assert!(run_completion(&files, &tenant, id).await.is_err());
        assert_eq!(files.session(&tenant, &ada, id).await.unwrap().session.status, "completing");
        assert!(storage.keys_with_prefix("files/").await.unwrap().is_empty());

        let job =
            JobContext::for_tenant(tenant.clone(), COMPLETE_SESSION, json!({"session_id": id}), 5);
        CompleteSession { service: files.clone() }.gave_up(&job, "storage down").await;
        let state = files.session(&tenant, &ada, id).await.unwrap();
        assert_eq!(
            (state.session.status.as_str(), state.session.error.as_deref(), state.received_parts),
            ("failed", Some("files.upload_session_failed"), 0)
        );
        assert_eq!(jobs(&database, REMOVE_PARTS).await, 1);
        let refused = files.request_completion(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(refused.code(), "files.upload_session_failed");
        let refused = put(&files, &tenant, &ada, id, 1).await.unwrap_err();
        assert_eq!(refused.code(), "files.upload_session_failed");
        // Phiên hỏng huỷ được (xoá dòng).
        files.cancel_session(&tenant, &ada, id).await.unwrap();

        let stuck = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put_all(&files, &tenant, &ada, stuck).await;
        files.request_completion(&tenant, &ada, stuck).await.unwrap();
        let later = Timestamp::now() + Duration::from_hours(49);
        files
            .purge_sessions(&registry, autoxide_testkit::all_tenants(&database), later)
            .await
            .unwrap();
        assert_eq!(files.session(&tenant, &ada, stuck).await.unwrap().session.status, "failed");
    })
    .await
    .unwrap();
}

/// Dữ liệu cá nhân: bản xuất có phiên tải lên; tài khoản bị xoá thì phiên (đang chờ, đang nối) của người đó bị xoá
/// cùng nội dung phần; job hoàn tất chạy sau đó không tạo file nào.
#[tokio::test]
async fn xoa_tai_khoan_xoa_phien() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let (ada, bob) = (uploader(), uploader());
        let waiting = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &ada, waiting, 1).await.unwrap();
        let joining = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put_all(&files, &tenant, &ada, joining).await;
        files.request_completion(&tenant, &ada, joining).await.unwrap();
        let kept = files.start_session(&tenant, &bob, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &bob, kept, 1).await.unwrap();

        let exported = files.export(&tenant, ada.user_id()).await.unwrap();
        assert_eq!(exported["upload_sessions"].as_array().unwrap().len(), 2);
        assert_eq!(exported["upload_sessions"][0]["name"], "hello.txt");

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        files.handle(&deleted).await.unwrap();
        files.handle(&deleted).await.unwrap();
        run_completion(&files, &tenant, joining).await.unwrap();
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 0);
        assert!(storage.keys_with_prefix("files/").await.unwrap().is_empty());
        assert_eq!(storage.keys_with_prefix("files-parts/").await.unwrap().len(), 1);
        let exported = files.export(&tenant, ada.user_id()).await.unwrap();
        assert_eq!(exported, json!({"files": [], "upload_sessions": []}));
        assert_eq!(files.session(&tenant, &bob, kept).await.unwrap().received_parts, 1);
    })
    .await
    .unwrap();
}

/// Job dọn mồ côi hằng ngày: nội dung phần không còn phiên sống bị xoá (sau 24 giờ); phần của phiên đang chờ và
/// file đang nối của phiên `completing` (chưa có dòng file) thì giữ.
#[tokio::test]
async fn don_noi_dung_phan_mo_coi() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let registry = DatabaseRegistry::single(database.clone());
        let ada = uploader();
        let waiting = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &ada, waiting, 1).await.unwrap();
        let joining = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put_all(&files, &tenant, &ada, joining).await;
        files.request_completion(&tenant, &ada, joining).await.unwrap();
        storage.put(&format!("files/{joining}"), body(b"half")).await.unwrap();
        let dead = Uuid::now_v7();
        let orphan = crate::entity::part_key(dead, Uuid::now_v7());
        storage.put(&orphan, body(b"left over")).await.unwrap();

        let later = Timestamp::now() + Duration::from_hours(25);
        files.clean_orphans(&registry, later).await.unwrap();
        assert!(storage.get(&orphan).await.unwrap().is_none());
        assert_eq!(
            storage.keys_with_prefix(&format!("files-parts/{waiting}/")).await.unwrap().len(),
            1
        );
        assert_eq!(
            storage.keys_with_prefix(&format!("files-parts/{joining}/")).await.unwrap().len(),
            3
        );
        assert!(storage.get(&format!("files/{joining}")).await.unwrap().is_some());
    })
    .await
    .unwrap();
}

/// Trên ổ đĩa và trên S3 thật (khi có): cùng một đường, nội dung nhiều phần lớn hơn một khúc ghi.
#[tokio::test]
async fn chay_tren_o_dia_va_s3() {
    let mut backends: Vec<Vec<(&'static str, String)>> = Vec::new();
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    backends.push(vec![("AUTOXIDE_FILES_DIR", dir.display().to_string())]);
    if let Some(s3) = autoxide_testkit::s3_settings() {
        backends.push(s3);
    }
    for settings in backends {
        TestDatabase::run(async |test| {
            let source = autoxide_kernel::unstable::config::ConfigSource::from_pairs(
                settings.iter().map(|(name, value)| (*name, value.as_str())),
            );
            let mut reader = autoxide_kernel::config::ConfigReader::new(&source);
            let config = crate::config::FilesConfig::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let storage: Arc<dyn Storage> =
                Arc::new(crate::store::ObjectStorage::open(&config.backend).unwrap());
            let (files, database) = service_on(test, no_limits(), storage.clone()).await;
            let tenant = TenantContext::default_on(database.clone());
            let ada = uploader();
            // 20 MiB + 5 byte, phần 6 MiB: bốn phần, nối lại vượt một khúc ghi multipart 8 MiB của S3.
            let content: Vec<u8> = (0..=250u8).cycle().take(20 * 1024 * 1024 + 5).collect();
            let part_size = 6 * 1024 * 1024;
            let new = NewSession {
                name: "data.bin".to_owned(),
                content_type: "application/octet-stream".to_owned(),
                size: content.len() as u64,
                part_size: Some(part_size as u64),
                sha256: Some(sha(&content)),
            };
            let id = files.start_session(&tenant, &ada, new).await.unwrap().session.id;
            for (index, chunk) in content.chunks(part_size).enumerate().rev() {
                let number = index as u64 + 1;
                files.put_part(&tenant, &ada, id, number, &sha(chunk), body(chunk)).await.unwrap();
            }
            let file = complete(&files, &tenant, &ada, id).await;
            assert_eq!(file.sha256, sha(&content));
            assert!(read(&files, &tenant, &ada, file.id).await == content);
            run_remove_parts(&files, &tenant, id).await;
            assert!(storage.keys_with_prefix("files-parts/").await.unwrap().is_empty());
            files.delete(&tenant, &ada, file.id).await.unwrap();
        })
        .await
        .unwrap();
    }
}

/// Ổ đĩa: service của `testing` (thư mục tạm) cũng chạy, kể cả huỷ.
#[tokio::test]
async fn huy_tren_o_dia() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let id = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        put(&files, &tenant, &ada, id, 2).await.unwrap();
        files.cancel_session(&tenant, &ada, id).await.unwrap();
        run_remove_parts(&files, &tenant, id).await;
        assert!(files.storage().keys_with_prefix("files-parts/").await.unwrap().is_empty());
        let gone = files.cancel_session(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(gone.code(), "files.upload_session_not_found");
    })
    .await
    .unwrap();
}

/// Nơi lưu giả có chốt: mọi lệnh ghi khoá bắt đầu bằng `prefix` chờ nhau tới đủ hai lệnh rồi mới ghi — hai lệnh
/// chắc chắn chạy chồng nhau tới tận bước commit, không phụ thuộc may rủi của lịch chạy.
struct Gated {
    inner: Arc<MemoryStorage>,
    prefix: &'static str,
    barrier: tokio::sync::Barrier,
}

#[autoxide_kernel::async_trait]
impl Storage for Gated {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        if key.starts_with(self.prefix) {
            self.barrier.wait().await;
        }
        self.inner.put(key, content).await
    }

    async fn get(
        &self,
        key: &str,
    ) -> Result<Option<autoxide_kernel::unstable::storage::StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
}

/// Hai lần gửi cùng một phần ghi xong nội dung cùng lúc rồi mới ghi dòng: chỉ một phần còn lại. Hai lượt chạy của
/// job hoàn tất cùng nối xong rồi mới commit (job bị chạy lại khi lượt trước tưởng đã chết): một file, một event,
/// nội dung file không bị lượt thua xoá.
#[tokio::test]
async fn hai_lenh_chong_nhau_den_tan_commit() {
    TestDatabase::run(async |test| {
        let memory = Arc::new(MemoryStorage::new());
        for (prefix, completing) in [("files-parts/", false), ("files/", true)] {
            let gated = Arc::new(Gated {
                inner: memory.clone(),
                prefix,
                barrier: tokio::sync::Barrier::new(2),
            });
            let (files, database) = service_on(test, no_limits(), gated).await;
            let tenant = TenantContext::default_on(database.clone());
            let ada = uploader();
            let id = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
            let parts = format!("files-parts/{id}/");
            if !completing {
                let (one, two) = tokio::join!(
                    put(&files, &tenant, &ada, id, 1),
                    put(&files, &tenant, &ada, id, 1)
                );
                let (one, two) = (one.unwrap(), two.unwrap());
                assert_ne!(one.id, two.id);
                let page = files.parts(&tenant, &ada, id, &ascending()).await.unwrap();
                assert_eq!(page.data.len(), 1);
                let kept = page.data[0].id;
                assert!([one.id, two.id].contains(&kept));
                assert_eq!(memory.keys_with_prefix(&parts).await.unwrap(), [part_key(id, kept)]);
                continue;
            }
            put_all(&files, &tenant, &ada, id).await;
            files.request_completion(&tenant, &ada, id).await.unwrap();
            let (one, two) = tokio::join!(
                run_completion(&files, &tenant, id),
                run_completion(&files, &tenant, id)
            );
            one.unwrap();
            two.unwrap();
            assert_eq!(read(&files, &tenant, &ada, id).await, CONTENT);
            assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 1);
            assert_eq!(count(&database, "SELECT COUNT(*) FROM files_events").await, 1);
        }
    })
    .await
    .unwrap();
}

/// Bộ đếm đối soát hạn mức (`StorageCounter`) cộng cỡ của phiên chưa xong với file đã có: chỗ giữ sót được sửa lại
/// đúng; phiên đã xong chỉ còn tính qua file của nó, phiên huỷ không tính.
#[tokio::test]
async fn bo_dem_han_muc_cong_phien_chua_xong() {
    use autoxide_kernel::unstable::entitlement::UsageCounter as _;
    TestDatabase::run(async |test| {
        let (files, _storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let counter = crate::service::StorageCounter;
        let waiting = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        let done = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        let dropped = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        assert_eq!(counter.count(&tenant).await.unwrap(), 33);
        put_all(&files, &tenant, &ada, done).await;
        complete(&files, &tenant, &ada, done).await;
        files.cancel_session(&tenant, &ada, dropped).await.unwrap();
        assert_eq!(counter.count(&tenant).await.unwrap(), 22);
        files.cancel_session(&tenant, &ada, waiting).await.unwrap();
        assert_eq!(counter.count(&tenant).await.unwrap(), 11);
    })
    .await
    .unwrap();
}
