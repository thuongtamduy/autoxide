//! Hạn lưu khai ở `retention.rs` khớp hành vi thật của các job dọn, trên cả hai database: lượt tải lên chưa tới hạn
//! thì giữ, quá hạn thì dọn, dòng đã kết thúc giữ đủ `ENDED_UPLOAD_KEEP_DAYS` ngày rồi mới xoá.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::privacy::Keep;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use uuid::Uuid;

use crate::entity::UploadRow;
use crate::retention::ENDED_UPLOAD_KEEP_DAYS;
use crate::testing::{no_limits, service_on};

/// Module khai đủ ba loại dữ liệu vào danh mục của kernel, loại nào cũng có mô tả, và hạn của lượt tải lên theo cấu hình
/// (`AUTOXIDE_FILES_UPLOAD_HOURS` 49 giờ + 48 giờ hoàn tất = 97 giờ → 5 ngày làm tròn lên, cộng 1 ngày biên và thời gian giữ dòng đã kết thúc).
#[tokio::test]
async fn manifest_khai_han_luu_cua_files() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .setting("AUTOXIDE_FILES_UPLOAD_HOURS", "49")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let catalog = app.modules().retention();
        let ours: Vec<_> =
            catalog.all().iter().filter(|(module, _)| *module == "files").map(|(_, p)| p).collect();
        let names: Vec<_> = ours.iter().map(|policy| policy.name).collect();
        assert_eq!(names, ["files.files", "files.uploads", "files.share_links"]);
        assert!(ours.iter().all(|policy| !policy.description.is_empty()));
        assert_eq!((ours[0].keep, ours[2].keep), (Keep::UntilDeleted, Keep::UntilDeleted));
        assert_eq!(ours[1].keep, Keep::Days(5 + 1 + ENDED_UPLOAD_KEEP_DAYS));
        assert_eq!(ours[1].setting, Some("AUTOXIDE_FILES_UPLOAD_HOURS"));
    })
    .await
    .unwrap();
}

/// Hạn khai bằng đúng hành vi của job: lượt đang chờ giữ tới hạn của lượt; dòng đã kết thúc giữ thêm
/// `ENDED_UPLOAD_KEEP_DAYS` ngày (sát mốc: còn / mất).
#[tokio::test]
async fn han_luu_cua_luot_tai_len_khop_job_don() {
    TestDatabase::run(async |test| {
        let (files, database) = service_on(test, no_limits(), Arc::new(MemoryStorage::new())).await;
        let tenant = TenantContext::default_on(database.clone());
        let registry = DatabaseRegistry::single(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let start = async |name: &str| {
            let input = crate::uploads::StartUpload {
                name: name.into(),
                content_type: "application/octet-stream".into(),
                size: 3,
                sha256: None,
            };
            files.start_upload(&tenant, &ada, input).await.unwrap().upload
        };
        let sweep = async |at: Timestamp| {
            files
                .sweep_uploads(&registry, autoxide_testkit::all_tenants(&database), at)
                .await
                .unwrap()
        };
        let rows = async || -> Vec<Uuid> {
            let rows: Vec<UploadRow> =
                tenant.db().read_latest().find::<UploadRow>().all().await.unwrap();
            rows.into_iter().map(|row| row.id).collect()
        };

        // Lượt chờ: còn trước hạn, mất sau hạn.
        let waiting = start("waiting.bin").await;
        let ends = rows_expiry(&tenant, waiting.id).await;
        sweep(ends - Duration::from_mins(1)).await;
        assert_eq!(rows().await, [waiting.id]);
        assert_eq!(sweep(ends + Duration::from_mins(1)).await, 1);
        assert!(rows().await.is_empty());

        // Lượt hỏng (kẹt `completing` quá hạn): giữ tới hết `ENDED_UPLOAD_KEEP_DAYS` ngày sau hạn.
        let stuck = start("stuck.bin").await;
        let ends = rows_expiry(&tenant, stuck.id).await;
        let keep = Duration::from_days(i64::from(ENDED_UPLOAD_KEEP_DAYS));
        {
            let transaction = tenant.db().begin_write().await.unwrap();
            transaction
                .update::<UploadRow>()
                .set(UploadRow::STATUS, "completing".to_owned())
                .filter(UploadRow::ID.eq(stuck.id))
                .exec()
                .await
                .unwrap();
            transaction.commit().await.unwrap();
        }
        sweep(ends + Duration::from_mins(1)).await; // thành `failed`
        // Từ đây `expires_at` là lúc lượt kết thúc: mốc giữ dòng tính từ đó.
        let ends = rows_expiry(&tenant, stuck.id).await;
        sweep(ends + keep - Duration::from_hours(1)).await;
        assert_eq!(rows().await, [stuck.id], "chưa đủ {ENDED_UPLOAD_KEEP_DAYS} ngày: còn");
        sweep(ends + keep + Duration::from_hours(1)).await;
        assert!(rows().await.is_empty(), "quá {ENDED_UPLOAD_KEEP_DAYS} ngày: mất");
    })
    .await
    .unwrap();
}

async fn rows_expiry(tenant: &TenantContext, id: Uuid) -> Timestamp {
    let row: Option<UploadRow> = tenant
        .db()
        .read_latest()
        .find::<UploadRow>()
        .filter(UploadRow::ID.eq(id))
        .one()
        .await
        .unwrap();
    row.unwrap().expires_at
}
