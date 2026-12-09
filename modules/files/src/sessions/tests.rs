//! Test của upload session, trên cả hai database: nơi lưu giả trong bộ nhớ (nhìn thấy từng khoá), ổ đĩa, và S3
//! thật khi `TEST_S3_ENDPOINT` được đặt (gate luôn đặt, dùng moto).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::pagination::PageRequest;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::storage::{ByteStream, Storage, TenantStorage};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::{MemoryStorage, TestDatabase};
use bytes::Bytes;
use sha2::Sha256;
use uuid::Uuid;

use futures_util::TryStreamExt as _;

use super::*;
use crate::testing::{no_limits, service, service_on};
use crate::uploads::Completed;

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

async fn count(database: &Database, sql: &str) -> i64 {
    let rows = autoxide_testkit::all_tenants(database).read().sql(sql).all::<(i64,)>().await;
    rows.unwrap()[0].0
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

/// Trọn một lượt: phần gửi lệch thứ tự, hỏi tiến độ, hoàn tất thành file đúng nội dung; hoàn tất lại trả cùng file;
/// phần được dọn khỏi nơi lưu và database.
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
        assert_eq!(started.received_parts, 0);

        put(&files, &tenant, &ada, id, 3).await.unwrap();
        put(&files, &tenant, &ada, id, 1).await.unwrap();
        let state = files.session(&tenant, &ada, id).await.unwrap();
        assert_eq!((state.received_parts, state.received_bytes), (2, 7));
        let page = files.parts(&tenant, &ada, id, &ascending()).await.unwrap();
        let numbers: Vec<i64> = page.data.iter().map(|part| part.number).collect();
        assert_eq!(numbers, [1, 3]);

        let missing = files.complete_session(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(
            (missing.kind(), missing.code()),
            (ErrorKind::Conflict, "files.upload_session_incomplete")
        );
        assert!(missing.message().contains("part 2"), "{}", missing.message());

        put(&files, &tenant, &ada, id, 2).await.unwrap();
        let Completed::Created(file) = files.complete_session(&tenant, &ada, id).await.unwrap()
        else {
            panic!("expected a new file")
        };
        assert_eq!((file.name.as_str(), file.size), ("hello.txt", 11));
        assert_eq!(file.sha256, sha(CONTENT));
        assert_eq!(read(&files, &tenant, &ada, file.id).await, CONTENT);
        let Completed::Existing(again) = files.complete_session(&tenant, &ada, id).await.unwrap()
        else {
            panic!("expected the same file")
        };
        assert_eq!(again.id, file.id);
        let state = files.session(&tenant, &ada, id).await.unwrap();
        assert_eq!(
            (state.session.status.as_str(), state.session.file_id),
            ("completed", Some(file.id))
        );

        assert!(storage.keys_with_prefix("files-parts/").await.unwrap().is_empty());
        assert_eq!(
            storage.keys_with_prefix("files/").await.unwrap(),
            [format!("files/{}", file.id)]
        );
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_parts").await, 0);
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_events").await, 1);
        let closed = put(&files, &tenant, &ada, id, 1).await.unwrap_err();
        assert_eq!(closed.code(), "files.upload_session_completed");
        let closed = files.cancel_session(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(closed.code(), "files.upload_session_completed");
    })
    .await
    .unwrap();
}

/// Rớt mạng giữa một phần: phần đó không được giữ (không dòng, không nội dung); gửi lại thì nhận.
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
        // Gửi lại một phần đã có: thay nó, nội dung cũ bị xoá.
        put(&files, &tenant, &ada, id, 2).await.unwrap();
        assert_eq!(storage.keys_with_prefix("files-parts/").await.unwrap().len(), 3);
        let Completed::Created(file) = files.complete_session(&tenant, &ada, id).await.unwrap()
        else {
            panic!("expected a new file")
        };
        assert_eq!(read(&files, &tenant, &ada, file.id).await, CONTENT);
        assert!(storage.keys_with_prefix("files-parts/").await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Đầu vào sai báo mọi lỗi một lần; phần sai cỡ, sai SHA-256 hay quá cỡ không được giữ; SHA-256 cả file sai thì
/// không tạo file, phiên vẫn còn.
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
        // Quá 10 000 phần.
        let many = NewSession { size: 10_001, part_size: Some(1), ..request(None) };
        let error = files.start_session(&tenant, &ada, many).await.unwrap_err();
        assert_eq!(error.fields()[0].field, "part_size");
        // Không chọn cỡ phần: server chọn, file nhỏ thành một phần.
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
        assert_eq!(files.session(&tenant, &ada, id).await.unwrap().received_parts, 0);

        for number in 1..=3 {
            put(&files, &tenant, &ada, id, number).await.unwrap();
        }
        let error = files.complete_session(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(error.code(), "files.upload_session_mismatch");
        assert!(storage.keys_with_prefix("files/").await.unwrap().is_empty());
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 0);
        assert_eq!(files.session(&tenant, &ada, id).await.unwrap().received_parts, 3);
    })
    .await
    .unwrap();
}

/// Phiên của người khác như không có; người quản lý thấy và hoàn tất được; khách khác không thấy; huỷ xoá phần.
#[tokio::test]
async fn cach_ly_nguoi_dung_va_khach() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let other = TenantContext::new(
            autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            autoxide_kernel::unstable::tenancy::TenantStatus::Active,
            autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
            database.clone(),
        );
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
            let hidden = files.complete_session(place, who, id).await.unwrap_err();
            assert_eq!(hidden.code(), "files.upload_session_not_found");
            let hidden = files.cancel_session(place, who, id).await.unwrap_err();
            assert_eq!(hidden.code(), "files.upload_session_not_found");
        }
        // Nội dung phần của khách khác nằm dưới tiền tố của khách đó.
        let theirs = files.start_session(&other, &bob, request(None)).await.unwrap().session.id;
        put(&files, &other, &bob, theirs, 1).await.unwrap();
        let prefix = format!("tenants/{}/files-parts/{theirs}/", other.id().as_uuid());
        assert_eq!(storage.keys_with_prefix(&prefix).await.unwrap().len(), 1);

        let manager = Principal::new(Uuid::now_v7(), ["files.manage".to_owned()]);
        assert_eq!(files.session(&tenant, &manager, id).await.unwrap().received_parts, 1);
        put(&files, &tenant, &manager, id, 2).await.unwrap();
        put(&files, &tenant, &manager, id, 3).await.unwrap();
        let Completed::Created(file) = files.complete_session(&tenant, &manager, id).await.unwrap()
        else {
            panic!("expected a new file")
        };
        // File thuộc người bắt đầu phiên.
        assert_eq!(file.owner_id, ada.user_id());

        files.cancel_session(&other, &bob, theirs).await.unwrap();
        let store = TenantStorage::new(storage.clone(), &other);
        assert!(store.keys_with_prefix("files-parts/").await.unwrap().is_empty());
        let gone = files.session(&other, &bob, theirs).await.unwrap_err();
        assert_eq!(gone.code(), "files.upload_session_not_found");
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_parts").await, 0);
    })
    .await
    .unwrap();
}

/// Ghi đồng thời: hai lần gửi cùng một phần chỉ để lại một phần; nhiều phần gửi song song đều được nhận; hai lệnh
/// hoàn tất cùng lúc chỉ tạo một file, lệnh thua trả cùng file và không để lại gì.
#[tokio::test]
async fn ghi_dong_thoi() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        for _ in 0..3 {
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
                files.complete_session(&tenant, &ada, id),
                files.complete_session(&tenant, &ada, id),
            );
            let (one, two) = (one.unwrap(), two.unwrap());
            let (created, existing) = match (one, two) {
                (Completed::Created(created), Completed::Existing(existing))
                | (Completed::Existing(existing), Completed::Created(created)) => {
                    (created, existing)
                }
                other => panic!("expected one new file and the same file again: {other:?}"),
            };
            assert_eq!(created.id, existing.id);
            assert_eq!(read(&files, &tenant, &ada, created.id).await, CONTENT);
            assert!(storage.keys_with_prefix(&prefix).await.unwrap().is_empty());
        }
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 3);
        assert_eq!(storage.keys_with_prefix("files/").await.unwrap().len(), 3);
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_events").await, 3);
    })
    .await
    .unwrap();
}

/// Phiên quá hạn: không nhận phần, không hoàn tất; job dọn xoá phiên và phần, chạy lại không sao; phiên đã xong giữ
/// file, dòng của nó bị xoá sau một tuần.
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
        for number in 1..=3 {
            put(&files, &tenant, &ada, done, number).await.unwrap();
        }
        let Completed::Created(file) = files.complete_session(&tenant, &ada, done).await.unwrap()
        else {
            panic!("expected a new file")
        };
        let purge = async |at: Timestamp| {
            files
                .purge_sessions(&registry, autoxide_testkit::all_tenants(&database), at)
                .await
                .unwrap()
        };
        assert_eq!(purge(Timestamp::now()).await, 0);

        // Đẩy hạn về quá khứ: không nhận phần, không hoàn tất.
        let past = Timestamp::now() - Duration::from_hours(1);
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<SessionRow>()
            .set(SessionRow::EXPIRES_AT, past)
            .filter(SessionRow::ID.eq(abandoned))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let late = put(&files, &tenant, &ada, abandoned, 2).await.unwrap_err();
        assert_eq!(late.code(), "files.upload_session_expired");
        let late = files.complete_session(&tenant, &ada, abandoned).await.unwrap_err();
        assert_eq!(late.code(), "files.upload_session_expired");

        assert_eq!(purge(Timestamp::now()).await, 1);
        assert_eq!(purge(Timestamp::now()).await, 0);
        assert!(storage.keys_with_prefix("files-parts/").await.unwrap().is_empty());
        let gone = files.session(&tenant, &ada, abandoned).await.unwrap_err();
        assert_eq!(gone.code(), "files.upload_session_not_found");
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_parts").await, 0);

        // Một tuần sau hạn: dòng của phiên đã xong cũng được xoá, file vẫn còn.
        let week = Timestamp::now() + Duration::from_hours(24 * 9);
        purge(week).await;
        assert_eq!(count(&database, "SELECT COUNT(*) FROM files_upload_sessions").await, 0);
        assert!(files.get(&tenant, &ada, file.id).await.is_ok());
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
            let Completed::Created(file) = files.complete_session(&tenant, &ada, id).await.unwrap()
            else {
                panic!("expected a new file")
            };
            assert_eq!(file.sha256, sha(&content));
            assert!(read(&files, &tenant, &ada, file.id).await == content);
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
        assert!(files.storage().keys_with_prefix("files-parts/").await.unwrap().is_empty());
        let gone = files.cancel_session(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(gone.code(), "files.upload_session_not_found");
    })
    .await
    .unwrap();
}

/// Nơi lưu giả có chốt: mọi lệnh ghi khoá bắt đầu bằng `prefix` chờ nhau tới đủ `parties` lệnh rồi mới ghi — hai
/// lệnh chắc chắn chạy chồng nhau tới tận bước commit, không phụ thuộc may rủi của lịch chạy.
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

/// Hai lần gửi cùng một phần ghi xong nội dung cùng lúc, rồi mới ghi dòng: chỉ một phần còn lại (dòng và nội dung).
/// Hai lệnh hoàn tất cùng nối xong file của mình rồi mới commit: lệnh thua xoá bản của nó, trả cùng file của lệnh
/// thắng; không thừa file, không thừa event.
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
                assert_eq!(
                    memory.keys_with_prefix(&parts).await.unwrap(),
                    [crate::entity::part_key(id, kept)]
                );
                continue;
            }
            for number in 1..=3 {
                put(&files, &tenant, &ada, id, number).await.unwrap();
            }
            let before = memory.keys_with_prefix("files/").await.unwrap().len();
            let (one, two) = tokio::join!(
                files.complete_session(&tenant, &ada, id),
                files.complete_session(&tenant, &ada, id)
            );
            let (created, existing) = match (one.unwrap(), two.unwrap()) {
                (Completed::Created(created), Completed::Existing(existing))
                | (Completed::Existing(existing), Completed::Created(created)) => {
                    (created, existing)
                }
                other => panic!("expected one new file and the same file again: {other:?}"),
            };
            assert_eq!(created.id, existing.id);
            assert_eq!(read(&files, &tenant, &ada, created.id).await, CONTENT);
            assert_eq!(memory.keys_with_prefix("files/").await.unwrap().len(), before + 1);
            assert!(memory.keys_with_prefix(&parts).await.unwrap().is_empty());
            assert_eq!(count(&database, "SELECT COUNT(*) FROM files_file").await, 1);
            assert_eq!(count(&database, "SELECT COUNT(*) FROM files_events").await, 1);
        }
    })
    .await
    .unwrap();
}

/// Một phần biến mất khỏi nơi lưu giữa lúc hoàn tất (bị gửi lại, nội dung cũ đã xoá): báo 409 để client hoàn tất
/// lại, không phải lỗi máy chủ; không để lại file dở.
#[tokio::test]
async fn phan_doi_giua_luc_hoan_tat_bao_409() {
    TestDatabase::run(async |test| {
        let (files, storage, database) = memory(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let id = files.start_session(&tenant, &ada, request(None)).await.unwrap().session.id;
        let mut parts = Vec::new();
        for number in 1..=3 {
            parts.push(put(&files, &tenant, &ada, id, number).await.unwrap());
        }
        storage.delete(&crate::entity::part_key(id, parts[1].id)).await.unwrap();
        let error = files.complete_session(&tenant, &ada, id).await.unwrap_err();
        assert_eq!(
            (error.kind(), error.code()),
            (ErrorKind::Conflict, "files.upload_session_changed")
        );
        assert!(storage.keys_with_prefix("files/").await.unwrap().is_empty());
        put(&files, &tenant, &ada, id, 2).await.unwrap();
        assert!(matches!(
            files.complete_session(&tenant, &ada, id).await.unwrap(),
            Completed::Created(_)
        ));
    })
    .await
    .unwrap();
}
