//! Test của phần kết thúc và dọn lượt tải lên (`cleanup.rs`), trên cả hai database: job dọn mỗi giờ (lượt quá hạn,
//! lượt kẹt `completing`, dòng cũ, file kẹt `pending_scan`), job xoá nội dung tạm (cả multipart trên S3), xoá theo
//! tài khoản, hạn mức.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::job::JobContext;
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::entitlement::UsageCounter as _;
use autoxide_testkit::{MemoryStorage, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::entity::{FileRow, UploadRow};
use crate::service::StorageCounter;
use crate::testing::{no_limits, send_parts, service_on};

fn uploader() -> Principal {
    Principal::new(Uuid::now_v7(), ["files.upload".to_owned()])
}

fn input(content: &[u8]) -> crate::uploads::StartUpload {
    crate::uploads::StartUpload {
        name: "a.bin".into(),
        content_type: "application/octet-stream".into(),
        size: content.len() as u64,
        sha256: None,
    }
}

async fn set(tenant: &TenantContext, id: Uuid, status: &str, expires_at: Timestamp) {
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<UploadRow>()
        .set(UploadRow::STATUS, status.to_owned())
        .set(UploadRow::EXPIRES_AT, expires_at)
        .filter(UploadRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn remove_content(
    files: &Arc<crate::service::FileService>,
    tenant: &TenantContext,
    upload: &UploadRow,
) {
    let payload = json!({
        "upload_id": upload.id,
        "storage_key": upload.storage_key,
        "multipart_id": upload.multipart_id,
    });
    let job = JobContext::for_tenant(tenant.clone(), REMOVE_CONTENT, payload, 1);
    RemoveContent { service: files.clone() }.run(&job).await.unwrap();
}

/// Lượt quá hạn (ổ đĩa và S3 nhiều phần): job dọn xoá dòng, trả chỗ giữ, job xoá nội dung xoá phần tạm và huỷ
/// multipart upload; lượt kẹt `completing` quá hạn hoàn tất thành `failed`; dòng của lượt đã kết thúc bị xoá sau một
/// tuần. Chạy lại không sao.
#[tokio::test]
async fn job_don_luot_qua_han_va_ket() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let (mut files, database) = service_on(test, no_limits(), storage.clone()).await;
        Arc::get_mut(&mut files).unwrap().uploads.part_bytes = 4;
        let tenant = TenantContext::default_on(database.clone());
        let registry = crate::testing::tenants(&database);
        let ada = uploader();
        let sweep = async |at: Timestamp| {
            files
                .sweep_uploads(&registry, autoxide_testkit::all_tenants(&database), at)
                .await
                .unwrap()
        };

        // Ổ đĩa: một phần đã gửi rồi bỏ.
        let abandoned =
            files.start_upload(&tenant, &ada, input(b"0123456789")).await.unwrap().upload;
        send_parts(&files, &tenant, &ada, abandoned.id, b"0123456789", None).await;
        // S3 nhiều phần, bỏ dở.
        storage.presign(true);
        let s3 = files.start_upload(&tenant, &ada, input(b"0123456789")).await.unwrap().upload;
        assert_eq!(storage.open_multipart_uploads(), 1);
        // Kẹt `completing`.
        let stuck = files.start_upload(&tenant, &ada, input(b"abc")).await.unwrap().upload;
        assert_eq!(StorageCounter.count(&tenant).await.unwrap(), 23);
        assert_eq!(sweep(Timestamp::now()).await, 0);

        let past = Timestamp::now() - Duration::from_hours(1);
        set(&tenant, abandoned.id, "pending", past).await;
        set(&tenant, s3.id, "pending", past).await;
        set(&tenant, stuck.id, "completing", past).await;
        assert_eq!(sweep(Timestamp::now()).await, 3);
        assert_eq!(sweep(Timestamp::now()).await, 0);
        for gone in [abandoned.id, s3.id] {
            let error = files.upload_state(&tenant, &ada, gone).await.unwrap_err();
            assert_eq!(error.code(), "files.upload_not_found");
        }
        let failed = files.upload_state(&tenant, &ada, stuck.id).await.unwrap().upload;
        assert_eq!(
            (failed.status.as_str(), failed.error.as_deref()),
            ("failed", Some("files.upload_failed"))
        );
        assert_eq!(StorageCounter.count(&tenant).await.unwrap(), 0);

        remove_content(&files, &tenant, &abandoned).await;
        remove_content(&files, &tenant, &s3).await;
        assert!(storage.keys_with_prefix("files-parts/").await.unwrap().is_empty());
        assert_eq!(storage.open_multipart_uploads(), 0);

        // Một tuần sau hạn: dòng của lượt hỏng bị xoá.
        sweep(Timestamp::now() + Duration::from_hours(24 * 8)).await;
        let rows: Vec<UploadRow> =
            tenant.db().read_latest().find::<UploadRow>().all().await.unwrap();
        assert!(rows.is_empty(), "{rows:?}");
    })
    .await
    .unwrap();
}

/// Một khách không mở được (không còn trong sổ) được đếm là lỗi và không giữ phần dọn của khách khác lại.
#[tokio::test]
async fn khach_khong_mo_duoc_khong_chan_khach_khac() {
    use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
    TestDatabase::run(async |test| {
        let (files, database) = service_on(test, no_limits(), Arc::new(MemoryStorage::new())).await;
        let tenant = TenantContext::default_on(database.clone());
        let lost = |id: u128| {
            let (id, status) = (TenantId::from_uuid(Uuid::from_u128(id)), TenantStatus::Active);
            TenantContext::new(id, "lost", "Lost", status, MAIN_PLACEMENT, database.clone())
        };
        let past = Timestamp::now() - Duration::from_hours(24 * 30);
        // ID nhỏ nhất và lớn nhất: hỏi khách nào trước cũng gặp khách lỗi ở một đầu.
        for tenant in [&lost(1), &tenant, &lost(u128::MAX)] {
            for status in ["completed", "pending"] {
                let started = files.start_upload(tenant, &uploader(), input(b"abc")).await.unwrap();
                set(tenant, started.upload.id, status, past).await;
            }
        }
        let registry = crate::testing::tenants(&database);
        let all = autoxide_testkit::all_tenants(&database);
        let ended = files.sweep_ended(&registry, &all, Timestamp::now()).await.unwrap();
        assert_eq!(ended, Swept { done: 1, failed: 2 });
        assert_eq!(files.sweep_uploads(&registry, all, Timestamp::now()).await.unwrap(), 1);
        let left = async |tenant: &TenantContext| {
            tenant.db().read_latest().find::<UploadRow>().all().await.unwrap().len()
        };
        assert_eq!((left(&tenant).await, left(&lost(1)).await), (0, 2));
    })
    .await
    .unwrap();
}

/// Job `files.sweep_uploads` chạy qua đúng đường job (`JobContext` của cả database, lý do nạp từ manifest của module):
/// lý do `files.sweep_uploads` đã khai thì quét được và dọn lượt quá hạn; ngữ cảnh job chưa nạp manifest (không lý do
/// nào) thì bị từ chối, không dọn gì.
#[tokio::test]
async fn job_don_chay_qua_duong_job_voi_ly_do_khai() {
    use autoxide_kernel::job::JobHandler as _;
    use autoxide_kernel::module::Module as _;
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let (files, database) = service_on(test, no_limits(), storage.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let abandoned = files.start_upload(&tenant, &ada, input(b"abc")).await.unwrap().upload;
        set(&tenant, abandoned.id, "pending", Timestamp::now() - Duration::from_hours(1)).await;
        let job = Sweep { service: files.clone(), tenants: crate::testing::tenants(&database) };
        let context = || JobContext::for_database(database.clone(), SWEEP, json!({}), 1);

        // Chưa nạp manifest: lý do không được nhận, lượt còn nguyên.
        let refused = job.run(&context()).await.unwrap_err();
        assert_eq!(refused.code(), "internal_error");
        assert!(files.upload_state(&tenant, &ada, abandoned.id).await.is_ok());

        job.run(&context().declared_by(&crate::module().manifest())).await.unwrap();
        let error = files.upload_state(&tenant, &ada, abandoned.id).await.unwrap_err();
        assert_eq!(error.code(), "files.upload_not_found");
    })
    .await
    .unwrap();
}

/// File kẹt `pending_scan` (tiến trình chết đúng trước khi job quét kịp đánh dấu): job dọn đánh dấu `scan_failed`
/// với lý do rõ khi quá hạn chờ; file mới chờ quét thì để nguyên; quét lại được.
#[tokio::test]
async fn file_ket_cho_quet_duoc_danh_dau() {
    TestDatabase::run(async |test| {
        let (files, database) = service_on(test, no_limits(), Arc::new(MemoryStorage::new())).await;
        let tenant = TenantContext::default_on(database.clone());
        let registry = crate::testing::tenants(&database);
        let ada = uploader();
        let file = crate::testing::upload(
            &files,
            &tenant,
            &ada,
            "a.bin",
            "application/octet-stream",
            b"x",
        )
        .await;
        // Như khi có máy quét lúc tải lên: chờ quét, mã quét xin từ hai ngày trước.
        let old = Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            u64::try_from((Timestamp::now() - Duration::from_hours(48)).as_unix_seconds()).unwrap(),
            0,
        ));
        let fresh = Uuid::now_v7();
        let other = crate::testing::upload(
            &files,
            &tenant,
            &ada,
            "b.bin",
            "application/octet-stream",
            b"y",
        )
        .await;
        for (id, scan_id) in [(file.id, old), (other.id, fresh)] {
            let transaction = tenant.db().begin_write().await.unwrap();
            transaction
                .update::<FileRow>()
                .set(FileRow::SCAN_STATUS, "pending_scan".to_owned())
                .set(FileRow::SCAN_ID, Some(scan_id))
                .filter(FileRow::ID.eq(id))
                .exec()
                .await
                .unwrap();
            transaction.commit().await.unwrap();
        }
        files
            .sweep_uploads(&registry, autoxide_testkit::all_tenants(&database), Timestamp::now())
            .await
            .unwrap();
        let stale = files.get(&tenant, &ada, file.id).await.unwrap();
        assert_eq!(stale.scan_status, "scan_failed");
        assert!(stale.scan_threat.unwrap().contains("did not finish in time"));
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let sql = "SELECT subject FROM files_events WHERE name = 'files.scan_failed'";
        let read = autoxide_testkit::all_tenants(&database).read();
        let failed = read.sql(sql).all::<(Option<String>,)>().await.unwrap();
        assert_eq!(failed, [(Some(format!("files.file:{}", file.id)),)]);
        assert_eq!(files.get(&tenant, &ada, other.id).await.unwrap().scan_status, "pending_scan");
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá: lượt của người đó (kể cả multipart trên S3) bị xoá cùng nội dung tạm, chỗ giữ được trả; bản xuất
/// dữ liệu có lượt của họ trước đó.
#[tokio::test]
async fn xoa_theo_tai_khoan() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let (mut files, database) = service_on(test, no_limits(), storage.clone()).await;
        Arc::get_mut(&mut files).unwrap().uploads.part_bytes = 4;
        let tenant = TenantContext::default_on(database.clone());
        let ada = uploader();
        let pending = files.start_upload(&tenant, &ada, input(b"0123456789")).await.unwrap().upload;
        send_parts(&files, &tenant, &ada, pending.id, b"0123456789", None).await;
        storage.presign(true);
        files.start_upload(&tenant, &ada, input(b"0123456789")).await.unwrap();
        let exported = files.export(&tenant, ada.user_id()).await.unwrap();
        assert_eq!(exported["uploads"].as_array().unwrap().len(), 2);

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
        assert!(storage.keys_with_prefix("files-parts/").await.unwrap().is_empty());
        assert_eq!(storage.open_multipart_uploads(), 0);
        assert_eq!(StorageCounter.count(&tenant).await.unwrap(), 0);
    })
    .await
    .unwrap();
}
