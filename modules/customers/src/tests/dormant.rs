//! Chế độ nghỉ (bước 70 P9): `customers` có trong chương trình nhưng đang tắt vẫn dọn lịch sử xem hàng quá hạn
//! (`DormantContext::retention_job`) — dữ liệu về một người không được giữ quá hạn chỉ vì module tắt.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::job::JobStatus;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::entity::recent_view;

/// Worker chạy `customers.purge_recent_views` theo lịch của nó ở database có bảng của `customers`: lượt xem quá
/// `AUTOXIDE_CUSTOMERS_RECENT_VIEWS_DAYS` (mặc định 90 ngày) bị xoá dù module không chạy, lượt xem mới giữ nguyên.
#[tokio::test]
async fn module_tat_van_don_theo_han() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `customers`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let view = |product: Uuid, at: Timestamp| recent_view::Model {
            tenant_id: TenantKey::new(tenant.id()),
            profile_id: Uuid::now_v7(),
            product_id: product,
            viewed_at: at,
        };
        let (old, fresh) = (Uuid::now_v7(), Uuid::now_v7());
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(view(old, now - Duration::from_hours(24 * 400))).exec().await.unwrap();
        transaction.insert(view(fresh, now)).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("customers", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "customers.purge_recent_views"), "{done:?}");
        assert!(worker.list("customers", JobStatus::Failed, 10).await.unwrap().is_empty());

        let left: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<recent_view::Model>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.product_id)
            .collect();
        assert_eq!(left, vec![fresh]);
    })
    .await
    .unwrap();
}
