//! Chế độ nghỉ (bước 70 P9): `analytics` có trong chương trình nhưng đang tắt vẫn góp phần vào bản xuất dữ
//! liệu cá nhân và vẫn gỡ `user_id` khỏi sự kiện khi tài khoản bị xoá — bảng của nó còn từ hồi module chạy.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::entity::EventRow;

/// App có `analytics` nhưng tắt, cùng bảng của `analytics` ở database chính như hồi nó còn chạy.
async fn dormant_app(test: &TestDatabase) -> (TestApp, TenantContext) {
    let app = TestApp::builder(test).module_turned_off(crate::module()).build().await.unwrap();
    assert!(app.modules().inactive().iter().any(|module| module.name == "analytics"));
    assert!(
        app.modules().user_deleted_receivers().contains(&"analytics"),
        "{:?}",
        app.modules().user_deleted_receivers()
    );
    let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
    migrator.up(app.database()).await.unwrap();
    let tenant = app.default_tenant();
    (app, tenant)
}

fn user_deleted(tenant: &TenantContext, user: Uuid) -> Delivered {
    Delivered::new(tenant.clone(), "auth", USER_DELETED.to_owned(), json!({"before": {"id": user}}))
}

#[tokio::test]
async fn module_tat_van_xuat_va_xoa_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let (app, tenant) = dormant_app(test).await;
        let user = Uuid::now_v7();
        let now = Timestamp::now();
        let id = Uuid::now_v7();
        let row = EventRow {
            id,
            tenant_id: TenantKey::from(tenant.id()),
            site_org_id: tenant.id().as_uuid(),
            occurred_at: now,
            day: "2026-11-25".into(),
            r#type: "page_view".into(),
            session_key: "s".into(),
            user_id: Some(user),
            path: "/pricing".into(),
            referrer_host: None,
            source: "direct".into(),
            landing: true,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_term: None,
            utm_content: None,
            object: None,
            props: None,
        };
        let tx = tenant.db().begin_write().await.unwrap();
        tx.insert(row).exec().await.unwrap();
        tx.commit().await.unwrap();

        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["analytics"]["events"][0]["path"], "/pricing", "{exported:?}");

        // Xoá tài khoản: sự kiện giữ lại nhưng không còn gắn với người đó.
        let deleted = user_deleted(&tenant, user);
        crate::privacy::DormantPrivacy.handle(&deleted).await.unwrap();
        crate::privacy::DormantPrivacy.handle(&deleted).await.unwrap();
        let read = tenant.db().read();
        let event =
            read.find::<EventRow>().filter(EventRow::ID.eq(id)).one().await.unwrap().unwrap();
        assert_eq!(event.user_id, None);
        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["analytics"], json!({"events": []}));
    })
    .await
    .unwrap();
}

/// Module tắt vẫn dọn theo hạn (`DormantContext::retention_job`): worker chạy `analytics.cleanup` theo lịch của nó
/// ở database có bảng của `analytics` — sự kiện thô quá `AUTOXIDE_ANALYTICS_RAW_RETENTION_DAYS` bị xoá dù module
/// không chạy, sự kiện còn hạn giữ nguyên.
#[tokio::test]
async fn module_tat_van_don_theo_han() {
    use autoxide_kernel::job::JobStatus;
    use autoxide_kernel::time::Duration;

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `analytics`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let event = |id: Uuid, at: Timestamp| EventRow {
            id,
            tenant_id: TenantKey::from(tenant.id()),
            site_org_id: tenant.id().as_uuid(),
            occurred_at: at,
            day: "2026-11-25".into(),
            r#type: "page_view".into(),
            session_key: "s".into(),
            user_id: Some(Uuid::now_v7()),
            path: "/pricing".into(),
            referrer_host: None,
            source: "direct".into(),
            landing: true,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_term: None,
            utm_content: None,
            object: None,
            props: None,
        };
        let (old, fresh) = (Uuid::now_v7(), Uuid::now_v7());
        let tx = tenant.db().begin_write().await.unwrap();
        tx.insert(event(old, now - Duration::from_hours(24 * 400))).exec().await.unwrap();
        tx.insert(event(fresh, now)).exec().await.unwrap();
        tx.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        assert!(
            !worker.modules().contains(&"analytics"),
            "no job queue of a turned-off module is exposed"
        );
        worker.run_once().await.unwrap();
        let done = worker.list("analytics", JobStatus::Completed, 10).await.unwrap();
        assert_eq!(done.len(), 1, "{done:?}");
        assert_eq!(done[0].kind, "analytics.cleanup");
        assert!(worker.list("analytics", JobStatus::Failed, 10).await.unwrap().is_empty());

        let left: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<EventRow>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(left, vec![fresh]);
    })
    .await
    .unwrap();
}
