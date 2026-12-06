//! Chế độ nghỉ (bước 70 P9): `comments` có trong chương trình nhưng đang tắt vẫn góp phần vào bản xuất dữ
//! liệu cá nhân và vẫn xoá dữ liệu của người đó khi tài khoản bị xoá — bảng của nó còn từ hồi module chạy.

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

/// Module đứng tên cho module mà `comments` phụ thuộc (`mail`): bộ chọn module chỉ cần tên
/// có mặt; module tắt không dùng gì của chúng.
struct Stand(&'static str);

impl autoxide_kernel::module::Module for Stand {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "")
    }
}

/// App có `comments` nhưng tắt, cùng bảng của `comments` ở database chính như hồi nó còn chạy.
async fn dormant_app(test: &TestDatabase) -> (TestApp, TenantContext) {
    let app = TestApp::builder(test)
        .module(Stand("mail"))
        .module_turned_off(crate::module())
        .build()
        .await
        .unwrap();
    assert!(app.modules().inactive().iter().any(|module| module.name == "comments"));
    assert!(
        app.modules().user_deleted_receivers().contains(&"comments"),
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
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .insert(crate::entity::profile::Model {
                tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                user_id: user,
                display_name: "Ada".into(),
                name_key: "ada".into(),
                created_at: now,
                updated_at: now,
            })
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["comments"]["profile"]["display_name"], "Ada", "{exported:?}");

        // Xoá tài khoản: hồ sơ bị xoá; nhận lại event cũng không lỗi.
        let deleted = user_deleted(&tenant, user);
        let privacy = crate::privacy::DormantPrivacy::new();
        privacy.handle(&deleted).await.unwrap();
        privacy.handle(&deleted).await.unwrap();
        let left = tenant
            .db()
            .read()
            .find::<crate::entity::profile::Model>()
            .filter(crate::entity::profile::Model::USER_ID.eq(user))
            .one()
            .await
            .unwrap();
        assert!(left.is_none());
        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["comments"]["profile"], json!(null));
    })
    .await
    .unwrap();
}

/// Module tắt vẫn dọn theo hạn (`DormantContext::retention_job`): worker chạy `comments.cleanup` theo lịch của nó ở
/// database có bảng của `comments` — bình luận chờ duyệt quá hạn bị xoá, dấu vết IP quá hạn bị xoá khỏi bình luận
/// còn lại, dù module không chạy (không ghi event: không ai giao event của module tắt).
#[tokio::test]
async fn module_tat_van_don_theo_han() {
    use autoxide_kernel::db::TenantKey;
    use autoxide_kernel::job::JobStatus;
    use autoxide_kernel::time::Duration;

    use crate::entity::{comment, target};

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Stand("mail"))
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `comments`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let old = now - Duration::from_hours(24 * 2000);
        let tenant_key = TenantKey::new(tenant.id());
        let row = |status: &str, published: bool, fingerprint: bool, at: Timestamp| {
            let id = Uuid::now_v7();
            comment::Model {
                id,
                tenant_id: tenant_key,
                target_type: "post".into(),
                target_id: "p1".into(),
                root_id: id,
                parent_id: None,
                reply_to_id: None,
                depth: 0,
                author_kind: "guest".into(),
                user_id: None,
                author_name: Some("Guest".into()),
                author_email: None,
                email_verified: false,
                search_key: String::new(),
                match_key: id.to_string(),
                content_hash: id.to_string(),
                body: "hello".into(),
                format: "text".into(),
                status: status.into(),
                hold_reason: None,
                edit_token_hash: None,
                edited_at: None,
                published_at: published.then_some(at),
                ip_fingerprint: fingerprint.then(|| "fp".to_owned()),
                locale: None,
                badges: String::new(),
                reply_count: 0,
                report_count: 0,
                reports_held_at: None,
                restricted_status: None,
                created_at: at,
                updated_at: at,
            }
        };
        let pending_old = row("pending", false, true, old);
        let published_old = row("published", true, true, old);
        let pending_new = row("pending", false, true, now);
        let (pending_old_id, published_old_id, pending_new_id) =
            (pending_old.id, published_old.id, pending_new.id);
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .insert(target::Model {
                tenant_id: tenant_key,
                target_type: "post".into(),
                target_id: "p1".into(),
                uid: Some(Uuid::now_v7()),
                state: "open".into(),
                hidden: false,
                closes_at: None,
                published_count: 1,
                pending_count: 2,
                published_thread_count: 1,
                pending_thread_count: 2,
                created_at: old,
                updated_at: old,
            })
            .exec()
            .await
            .unwrap();
        for comment in [pending_old, published_old, pending_new] {
            transaction.insert(comment).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("comments", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "comments.cleanup"), "{done:?}");
        assert!(worker.list("comments", JobStatus::Failed, 10).await.unwrap().is_empty());

        let rows = tenant.db().read().find::<comment::Model>().all().await.unwrap();
        // Chờ duyệt quá hạn bị xoá; bình luận đã từng hiện hay còn mới thì giữ.
        assert!(rows.iter().all(|row| row.id != pending_old_id), "{rows:?}");
        let published = rows.iter().find(|row| row.id == published_old_id).unwrap();
        assert_eq!(published.ip_fingerprint, None, "an expired IP trace is cleared");
        let fresh = rows.iter().find(|row| row.id == pending_new_id).unwrap();
        assert_eq!(fresh.ip_fingerprint.as_deref(), Some("fp"));
    })
    .await
    .unwrap();
}
