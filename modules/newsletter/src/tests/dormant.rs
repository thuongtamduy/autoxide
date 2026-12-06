//! Chế độ nghỉ (bước 70 P9): `newsletter` có trong chương trình nhưng đang tắt vẫn góp phần vào bản xuất dữ
//! liệu cá nhân và vẫn bỏ người tạo danh sách khi tài khoản bị xoá — bảng của nó còn từ hồi module chạy.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

/// Module đứng tên cho module mà `newsletter` phụ thuộc (`mail`): bộ chọn module chỉ cần tên
/// có mặt; module tắt không dùng gì của chúng.
struct Stand(&'static str);

impl autoxide_kernel::module::Module for Stand {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "")
    }
}

/// App có `newsletter` nhưng tắt, cùng bảng của `newsletter` ở database chính như hồi nó còn chạy.
async fn dormant_app(test: &TestDatabase) -> (TestApp, TenantContext) {
    let app = TestApp::builder(test)
        .module(Stand("mail"))
        .module_turned_off(crate::module())
        .build()
        .await
        .unwrap();
    assert!(app.modules().inactive().iter().any(|module| module.name == "newsletter"));
    assert!(
        app.modules().user_deleted_receivers().contains(&"newsletter"),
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
        let row = crate::entity::ListRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            key: "weekly".into(),
            name: "{}".into(),
            description: "{}".into(),
            double_opt_in: true,
            public: true,
            new_posts: "off".into(),
            new_post_locale: None,
            created_by: Some(user),
            created_at: now,
            updated_at: now,
        };
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(row).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["newsletter"]["lists"][0]["key"], "weekly", "{exported:?}");

        // Xoá tài khoản: danh sách vẫn giữ, chỉ bỏ người tạo; nhận lại event cũng vậy.
        let deleted = user_deleted(&tenant, user);
        crate::privacy::DormantPrivacy.handle(&deleted).await.unwrap();
        crate::privacy::DormantPrivacy.handle(&deleted).await.unwrap();
        let list = tenant
            .db()
            .read()
            .find::<crate::entity::ListRow>()
            .filter(crate::entity::ListRow::ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(list.created_by, None);
        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["newsletter"], json!({"lists": [], "campaigns": []}));
    })
    .await
    .unwrap();
}

/// Module tắt vẫn dọn theo hạn (`DormantContext::retention_job`): worker chạy `newsletter.cleanup` theo lịch của nó
/// ở database có bảng của `newsletter` — người đăng ký quá hạn mà không còn đăng ký hay lượt gửi nào bị xoá (email
/// không được giữ chỉ vì module tắt), người mới tạo giữ nguyên.
#[tokio::test]
async fn module_tat_van_don_theo_han() {
    use autoxide_kernel::job::JobStatus;
    use autoxide_kernel::time::Duration;

    use crate::entity::SubscriberRow;

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Stand("mail"))
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `newsletter`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let subscriber = |email: &str, at: Timestamp| SubscriberRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            email: email.into(),
            name: None,
            locale: "en".into(),
            status: "active".into(),
            blocked_reason: None,
            attributes: "{}".into(),
            soft_bounces: 0,
            created_at: at,
            updated_at: at,
        };
        let old = subscriber("old@example.com", now - Duration::from_hours(24 * 400));
        let fresh = subscriber("fresh@example.com", now);
        let fresh_id = fresh.id;
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(old).exec().await.unwrap();
        transaction.insert(fresh).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("newsletter", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "newsletter.cleanup"), "{done:?}");
        assert!(worker.list("newsletter", JobStatus::Failed, 10).await.unwrap().is_empty());

        let left: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<SubscriberRow>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(left, vec![fresh_id]);
    })
    .await
    .unwrap();
}
