//! Job dọn theo hạn `forms.cleanup` (một job mỗi database) qua `JobContext` với lý do xuyên khách đã khai, cả SQLite và
//! Postgres: dọn ở MỌI khách trên database, mỗi khách ở đúng khách của nó; module bật và phần nghỉ như nhau.

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::testing::FakeMailer;

/// Job dọn theo hạn (một job mỗi database) chạy qua `JobContext` với lý do `forms.cleanup` mà module khai: xoá bài quá
/// hạn giữ của form ở MỌI khách trên database, mỗi khách ở đúng khách của nó; phần nghỉ (module tắt) cũng vậy.
#[tokio::test]
async fn job_don_quet_moi_khach_bang_ly_do_da_khai() {
    use autoxide_kernel::job::{JobContext, JobHandler};
    TestDatabase::run(async |test| {
        let mailer: Arc<dyn Mailer> = Arc::new(FakeMailer::default());
        let storage: Arc<dyn Storage> = Arc::new(MemoryStorage::new());
        let admin = ["forms.read", "forms.manage", "forms.read_personal"];
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "admin-a", 1, &admin)
            .user_in("a", "site-a", 2, &["forms.submit"])
            .user_in("b", "admin-b", 3, &admin)
            .user_in("b", "site-b", 4, &["forms.submit"])
            .provide::<dyn Mailer>(mailer)
            .provide::<dyn Storage>(storage)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let settings = app.api::<dyn autoxide_kernel::tenancy::TenantSettings>().unwrap();
        let antispam = autoxide_kernel::unstable::antispam::AntispamConfig::default();
        let config = crate::config::FormsConfig::default();
        let (service, _, _, _) =
            crate::testing::service_with_settings(test, config.clone(), antispam, settings.clone())
                .await;
        let tenants = || app.tenant_directory(&crate::testing::manifest());
        let job = || {
            JobContext::for_database(
                app.database().clone(),
                crate::retention::CLEANUP,
                Value::Null,
                1,
            )
            .declared_by(&crate::testing::manifest())
        };
        for admin in ["admin-a", "admin-b"] {
            let body = json!({"key": "contact", "name": "Contact", "retention_days": 1, "fields": [
                {"key": "message", "type": "textarea", "label": {"en": "Message"}, "required": true}
            ]});
            let created = app.post("/api/v1/forms").token(admin).json(body).send().await.unwrap();
            assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.json());
        }
        for round in 0..2 {
            let mut submissions = Vec::new();
            for (admin, site) in [("admin-a", "site-a"), ("admin-b", "site-b")] {
                let sent = app
                    .post("/api/v1/forms/public/contact/submissions")
                    .token(site)
                    .json(json!({"data": {"message": "hello"}}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(sent.status_code(), StatusCode::CREATED, "{}", sent.json());
                submissions.push((admin, sent.json()["data"]["id"].as_str().unwrap().to_owned()));
            }
            // Bài của cả hai khách gửi từ hai ngày trước: quá hạn giữ một ngày.
            let all = autoxide_testkit::all_tenants(app.database());
            let write = all.begin_write().await.unwrap();
            write
                .update::<crate::entity::submission::Model>()
                .set(
                    crate::entity::submission::Model::CREATED_AT,
                    Timestamp::now() - Duration::from_hours(48),
                )
                .exec()
                .await
                .unwrap();
            write.commit().await.unwrap();
            if round == 0 {
                let cleanup =
                    crate::retention::Cleanup { service: service.clone(), tenants: tenants() };
                cleanup.run(&job()).await.unwrap();
            } else {
                let dormant = crate::retention::DormantCleanup {
                    config: config.clone(),
                    tenants: tenants(),
                    guard: None,
                    settings: Some(settings.clone()),
                };
                dormant.run(&job()).await.unwrap();
            }
            for (admin, id) in &submissions {
                let found = app
                    .get(&format!("/api/v1/forms/submissions/{id}"))
                    .token(admin)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(found.status_code(), StatusCode::NOT_FOUND, "round {round}, {admin}");
            }
        }
    })
    .await
    .unwrap();
}

/// Phần nghỉ (module tắt) xoá file CSV hết hạn qua kho file chung, đúng tiền tố của khách (`tenants/<id>/…`): bản xuất
/// hết hạn của khách b mất cả file lẫn dòng; file cùng khoá của khách a (bản xuất chưa hết hạn) còn nguyên.
#[tokio::test]
async fn phan_nghi_xoa_file_xuat_het_han_dung_tien_to_khach() {
    use autoxide_kernel::db::Queries as _;
    use autoxide_kernel::job::{JobContext, JobHandler};
    use autoxide_kernel::unstable::storage::{Storage as _, TenantStorage};
    TestDatabase::run(async |test| {
        let mailer: Arc<dyn Mailer> = Arc::new(FakeMailer::default());
        let storage = Arc::new(MemoryStorage::new());
        let shared: Arc<dyn Storage> = storage.clone();
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .provide::<dyn Mailer>(mailer)
            .provide::<dyn Storage>(shared.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let now = Timestamp::now();
        let mut keys = Vec::new();
        for (slug, expires) in
            [("a", now + Duration::from_hours(1)), ("b", now - Duration::from_hours(1))]
        {
            let tenant = app.tenant(slug).await.unwrap();
            let id = uuid::Uuid::now_v7();
            let key = crate::submissions::exports::storage_key(id);
            let content: autoxide_kernel::unstable::storage::ByteStream =
                Box::pin(futures_util::stream::once(async {
                    Ok(bytes::Bytes::from_static(b"a,b\n"))
                }));
            TenantStorage::new(shared.clone(), &tenant).put(&key, content).await.unwrap();
            let row = crate::entity::export::Model {
                id,
                tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                form_id: uuid::Uuid::now_v7(),
                requested_by: None,
                status_filter: None,
                state: "ready".to_owned(),
                row_count: Some(1),
                size: Some(4),
                storage_key: Some(key.clone()),
                created_at: now - Duration::from_hours(2),
                finished_at: Some(now - Duration::from_hours(2)),
                expires_at: Some(expires),
            };
            let write = tenant.db().begin_write().await.unwrap();
            write.insert(row).exec().await.unwrap();
            write.commit().await.unwrap();
            keys.push(format!("tenants/{}/{key}", tenant.id().as_uuid()));
        }
        assert!(keys.iter().all(|key| storage.bytes(key).is_some()), "{keys:?}");

        let dormant = crate::retention::DormantCleanup {
            config: crate::config::FormsConfig::default(),
            tenants: app.tenant_directory(&crate::testing::manifest()),
            guard: None,
            settings: None,
        };
        let job = JobContext::for_database(
            app.database().clone(),
            crate::retention::CLEANUP,
            Value::Null,
            1,
        )
        .declared_by(&crate::testing::manifest());
        dormant.run(&job).await.unwrap();

        assert!(storage.bytes(&keys[0]).is_some(), "file of tenant a kept");
        assert!(storage.bytes(&keys[1]).is_none(), "expired file of tenant b deleted");
        let all = autoxide_testkit::all_tenants(app.database());
        let left = all.read_latest().find::<crate::entity::export::Model>().count().await.unwrap();
        assert_eq!(left, 1);
    })
    .await
    .unwrap();
}
