//! Chế độ nghỉ (bước 70 P9): `compliance` có trong chương trình nhưng đang tắt vẫn xoá callback của nhà cung cấp
//! định danh quá hạn lưu (`DormantContext::retention_job`) — dữ liệu định danh không được giữ quá hạn chỉ vì module tắt.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::job::JobStatus;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::entity::kyc_callback;

/// Worker chạy `compliance.kyc_expiry` (chỉ phần xoá theo hạn) theo lịch của nó ở database có bảng của `compliance`:
/// callback đã xử lý quá `AUTOXIDE_COMPLIANCE_KYC_CALLBACK_RETENTION_DAYS` bị xoá dù module không chạy; callback còn
/// mới hay chưa xử lý giữ nguyên.
#[tokio::test]
async fn module_tat_van_xoa_callback_kyc_qua_han() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `compliance`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let old = now - Duration::from_hours(24 * 400);
        let callback = |at: Timestamp, processed: bool| kyc_callback::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            provider: "fake".into(),
            provider_reference: Uuid::now_v7().to_string(),
            body: "{}".into(),
            received_at: at,
            processed_at: processed.then_some(at),
        };
        let old_done = callback(old, true);
        let old_unprocessed = callback(old, false);
        let fresh = callback(now, true);
        let mut keep = vec![old_unprocessed.id, fresh.id];
        let transaction = tenant.db().begin_write().await.unwrap();
        for row in [old_done, old_unprocessed, fresh] {
            transaction.insert(row).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("compliance", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "compliance.kyc_expiry"), "{done:?}");
        assert!(done.iter().all(|job| job.kind == "compliance.kyc_expiry"), "{done:?}");
        assert!(worker.list("compliance", JobStatus::Failed, 10).await.unwrap().is_empty());

        let mut left: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<kyc_callback::Model>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        left.sort();
        keep.sort();
        assert_eq!(left, keep);
    })
    .await
    .unwrap();
}
