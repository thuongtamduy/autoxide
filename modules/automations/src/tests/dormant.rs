//! Chế độ nghỉ (bước 70 P9): `automations` có trong chương trình nhưng đang tắt vẫn xoá nhật ký lần chạy quá hạn lưu
//! (`DormantContext::retention_job`) — nhật ký giữ dữ liệu event, không được giữ quá hạn chỉ vì module tắt.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::job::JobStatus;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::entity::run;

/// Worker chạy `automations.prune` theo lịch của nó ở database có bảng của `automations`: lần chạy đã xong quá
/// `AUTOXIDE_AUTOMATIONS_RUN_RETENTION_DAYS` bị xoá dù module không chạy; lần còn mới hay chưa xong giữ nguyên.
#[tokio::test]
async fn module_tat_van_don_nhat_ky_theo_han() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `automations`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let old = now - Duration::from_hours(24 * 400);
        let row = |status: &str, at: Timestamp| run::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: tenant.id().as_uuid(),
            rule_id: Uuid::now_v7(),
            rule_version: 1,
            trigger_key: format!("manual:{}", Uuid::now_v7()),
            event_id: None,
            event_name: None,
            depth: 1,
            status: status.into(),
            cursor: 0,
            context: "{}".into(),
            definition: "{}".into(),
            steps: "[]".into(),
            error_code: None,
            error_message: None,
            approval_step: None,
            decided_by: None,
            triggered_by: None,
            rule_owner: None,
            resume_at: None,
            created_at: at,
            updated_at: at,
            finished_at: Some(at),
        };
        let old_done = row("succeeded", old);
        let old_waiting = row("waiting", old);
        let fresh = row("succeeded", now);
        let mut keep = vec![old_waiting.id, fresh.id];
        let transaction = tenant.db().begin_write().await.unwrap();
        for item in [old_done, old_waiting, fresh] {
            transaction.insert(item).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("automations", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "automations.prune"), "{done:?}");
        assert!(done.iter().all(|job| job.kind == "automations.prune"), "{done:?}");
        assert!(worker.list("automations", JobStatus::Failed, 10).await.unwrap().is_empty());

        let mut left: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<run::Model>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|item| item.id)
            .collect();
        left.sort();
        keep.sort();
        assert_eq!(left, keep);
    })
    .await
    .unwrap();
}
