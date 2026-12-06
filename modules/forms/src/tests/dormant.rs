//! Chế độ nghỉ (bước 70 P9): `forms` có trong chương trình nhưng đang tắt vẫn góp phần vào bản xuất dữ
//! liệu cá nhân và vẫn bỏ người tạo form khi tài khoản bị xoá — bảng của nó còn từ hồi module chạy.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

/// Module đứng tên cho module mà `forms` phụ thuộc (`mail`, `files`): bộ chọn module chỉ cần tên
/// có mặt; module tắt không dùng gì của chúng.
struct Stand(&'static str);

impl autoxide_kernel::module::Module for Stand {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "")
    }
}

/// App có `forms` nhưng tắt, cùng bảng của `forms` ở database chính như hồi nó còn chạy.
async fn dormant_app(test: &TestDatabase) -> (TestApp, TenantContext) {
    let app = TestApp::builder(test)
        .module(Stand("mail"))
        .module(Stand("files"))
        .module_turned_off(crate::module())
        .build()
        .await
        .unwrap();
    assert!(app.modules().inactive().iter().any(|module| module.name == "forms"));
    assert!(
        app.modules().user_deleted_receivers().contains(&"forms"),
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
        let row = crate::entity::form::Model {
            id,
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            org_id: None,
            key: "contact".into(),
            name: "Contact".into(),
            status: "open".into(),
            fields: "[]".into(),
            version: 1,
            allowed_origins: "[]".into(),
            success_message: "{}".into(),
            notify_emails: "[]".into(),
            reply_to_field: None,
            ip_limit_per_hour: None,
            email_limit_per_hour: None,
            retention_days: None,
            created_by: Some(user),
            created_at: now,
            updated_at: now,
        };
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(row).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["forms"]["forms"][0]["key"], "contact", "{exported:?}");

        // Xoá tài khoản: form vẫn giữ, chỉ bỏ người tạo; nhận lại event cũng vậy.
        let deleted = user_deleted(&tenant, user);
        crate::privacy::DormantPrivacy.handle(&deleted).await.unwrap();
        crate::privacy::DormantPrivacy.handle(&deleted).await.unwrap();
        let form = tenant
            .db()
            .read()
            .find::<crate::entity::form::Model>()
            .filter(crate::entity::form::Model::ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(form.created_by, None);
        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["forms"], json!({"forms": []}));
    })
    .await
    .unwrap();
}

/// Module tắt vẫn dọn theo hạn (`DormantContext::retention_job`): worker chạy `forms.cleanup` theo lịch của nó ở
/// database có bảng của `forms` — bài quá thời hạn giữ của form và file CSV xuất quá `expires_at` (file trước, dòng
/// sau) bị xoá dù module không chạy; không có job nào khác của module.
#[tokio::test]
async fn module_tat_van_don_theo_han() {
    use std::sync::Arc;

    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::storage::{Storage, TenantStorage};

    TestDatabase::run(async |test| {
        let storage: Arc<dyn Storage> = Arc::new(autoxide_testkit::MemoryStorage::default());
        let app = TestApp::builder(test)
            .module(Stand("mail"))
            .module(Stand("files"))
            .provide::<dyn Storage>(storage.clone())
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `forms`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let old = now - Duration::from_hours(24 * 3);
        let form_id = Uuid::now_v7();
        let form = crate::entity::form::Model {
            id: form_id,
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            org_id: None,
            key: "contact".into(),
            name: "Contact".into(),
            status: "open".into(),
            fields: "[]".into(),
            version: 1,
            allowed_origins: "[]".into(),
            success_message: "{}".into(),
            notify_emails: "[]".into(),
            reply_to_field: None,
            ip_limit_per_hour: None,
            email_limit_per_hour: None,
            retention_days: Some(1),
            created_by: None,
            created_at: old,
            updated_at: old,
        };
        let submission = |id: Uuid, at: Timestamp| crate::entity::submission::Model {
            id,
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            form_id,
            form_version: 1,
            data: "{}".into(),
            status: "new".into(),
            spam_reason: None,
            email: Some("ann@example.com".into()),
            locale: None,
            page_url: None,
            referrer: None,
            user_agent: None,
            ip_fingerprint: None,
            consent: None,
            content_hash: id.to_string(),
            search_key: String::new(),
            created_at: at,
            updated_at: at,
        };
        let (expired, fresh) = (Uuid::now_v7(), Uuid::now_v7());
        let export_id = Uuid::now_v7();
        let key = crate::submissions::exports::storage_key(export_id);
        let export = crate::entity::export::Model {
            id: export_id,
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            form_id,
            requested_by: None,
            status_filter: None,
            state: "done".into(),
            row_count: Some(1),
            size: Some(5),
            storage_key: Some(key.clone()),
            created_at: old,
            finished_at: Some(old),
            expires_at: Some(now - Duration::from_hours(1)),
        };
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(form).exec().await.unwrap();
        transaction.insert(submission(expired, old)).exec().await.unwrap();
        transaction.insert(submission(fresh, now)).exec().await.unwrap();
        transaction.insert(export).exec().await.unwrap();
        // Một job xuất còn chờ từ hồi module bật: module tắt không nhận nó (chỉ job dọn theo hạn).
        #[derive(serde::Serialize)]
        struct Leftover;
        impl autoxide_kernel::job::Job for Leftover {
            const KIND: &'static str = "forms.export";
        }
        autoxide_kernel::job::JobQueue::new("forms")
            .enqueue(&transaction, &tenant, &Leftover, Default::default())
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let store = TenantStorage::new(storage.clone(), &tenant);
        let body = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"a,b\n"))]);
        store.put(&key, Box::pin(body)).await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        assert!(
            !worker.modules().contains(&"forms"),
            "no job queue of a turned-off module is exposed"
        );
        worker.run_once().await.unwrap();
        // Job xuất còn chờ nguyên (chưa ai nhận, chưa vào dead-letter); `autoxide jobs` thấy hàng đợi của module tắt.
        use autoxide_kernel::job::JobStatus;
        let pending = worker.list("forms", JobStatus::Pending, 10).await.unwrap();
        assert!(
            pending.iter().any(|job| job.kind == "forms.export" && job.attempts == 0),
            "{pending:?}"
        );
        assert!(worker.list("forms", JobStatus::Failed, 10).await.unwrap().is_empty());
        let done = worker.list("forms", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "forms.cleanup"), "{done:?}");

        assert!(store.get(&key).await.unwrap().is_none(), "the expired export file is deleted");
        let read = tenant.db().read();
        let exports = read.find::<crate::entity::export::Model>().all().await.unwrap();
        assert!(exports.is_empty(), "{exports:?}");
        let left: Vec<Uuid> = read
            .find::<crate::entity::submission::Model>()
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

/// Module tắt, khách ở placement có kho file riêng mà bản cài không có kho chung: bản xuất CSV quá hạn vẫn bị xoá ở
/// kho riêng của placement (file trước, dòng sau) thay vì báo "không có kho file".
#[tokio::test]
async fn module_tat_xoa_ban_xuat_o_kho_rieng_cua_placement() {
    use std::sync::Arc;

    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::storage::{Storage, TenantStorage};

    TestDatabase::run(async |test| {
        let (app, tenant) = dormant_app(test).await;
        let own: Arc<dyn Storage> = Arc::new(autoxide_testkit::MemoryStorage::default());
        let tenant = tenant.with_storage(own.clone());
        let now = Timestamp::now();
        let export_id = Uuid::now_v7();
        let key = crate::submissions::exports::storage_key(export_id);
        let export = crate::entity::export::Model {
            id: export_id,
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            form_id: Uuid::now_v7(),
            requested_by: None,
            status_filter: None,
            state: "done".into(),
            row_count: Some(1),
            size: Some(5),
            storage_key: Some(key.clone()),
            created_at: now - Duration::from_hours(48),
            finished_at: Some(now - Duration::from_hours(48)),
            expires_at: Some(now - Duration::from_hours(1)),
        };
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(export).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let store = TenantStorage::new(own.clone(), &tenant);
        let body = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"a,b\n"))]);
        store.put(&key, Box::pin(body)).await.unwrap();

        let config = crate::config::FormsConfig::default();
        let sweep = crate::retention::Sweep {
            config: &config,
            settings: None,
            guard: None,
            outbox: None,
            storage: None,
        };
        let mut cleaned = crate::retention::Cleaned::default();
        sweep.cleanup_tenant(&tenant, now, &mut cleaned).await.unwrap();
        assert_eq!(cleaned.exports, 1);
        assert!(
            store.get(&key).await.unwrap().is_none(),
            "the file is deleted in the placement's store"
        );
        let exports =
            tenant.db().read().find::<crate::entity::export::Model>().all().await.unwrap();
        assert!(exports.is_empty(), "{exports:?}");
        drop(app);
    })
    .await
    .unwrap();
}
