//! Tài khoản khẩn cấp (break-glass, module `auth`) đăng nhập (bước 54): mọi quản trị viên của khách nhận một tin bảo
//! mật trong hộp thư và email, nêu tài khoản và cách đăng nhập; người không phải quản trị viên không nhận; event giao
//! lại không sinh tin thứ hai. Chạy trên SQLite và Postgres.

use super::*;

use autoxide_kernel::event::{Actor, Event, EventInfo};
use autoxide_kernel::module::{Manifest, Module};

/// Module `auth` giả: chỉ khai event `auth.emergency_sign_in` và bảng event của nó.
struct Auth;

impl Module for Auth {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
            .events([EventInfo::new("auth.emergency_sign_in", "An emergency account signed in.")
                .about_tenant()])
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "auth",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "auth",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                )]
            })
    }
}

#[derive(serde::Serialize)]
struct EmergencySignIn {
    after: serde_json::Value,
}

impl Event for EmergencySignIn {
    const NAME: &'static str = "auth.emergency_sign_in";
}

#[tokio::test]
async fn tai_khoan_khan_cap_dang_nhap_bao_moi_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let people = Arc::new(People(HashMap::from([
            (Uuid::from_u128(1), user(1, "admin@example.com")),
            (Uuid::from_u128(2), user(2, "alice@example.com")),
            (Uuid::from_u128(4), user(4, "admin-two@example.com")),
            (Uuid::from_u128(9), user(9, "break-glass@example.com")),
        ])));
        let mails = Arc::new(FakeMailer::new());
        let users: Arc<dyn Users> = people.clone();
        let admins: Arc<dyn TenantAdmins> = people;
        let mailer: Arc<dyn Mailer> = mails.clone();
        let app = TestApp::builder(test)
            .user("admin", 1, &[])
            .user("alice", 2, &[])
            .user("admin2", 4, &[])
            .provide::<dyn Users>(users)
            .provide::<dyn TenantAdmins>(admins)
            .provide::<dyn Mailer>(mailer)
            .module(Auth)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let outbox = autoxide_kernel::event::Outbox::standalone("auth", []);
        let event = EmergencySignIn { after: json!({"method": "password_and_mfa"}) };
        let transaction = tenant.db().begin_write().await.unwrap();
        let actor = Actor::user(Uuid::from_u128(9));
        outbox.record(&transaction, &tenant, actor, None, &event).await.unwrap();
        transaction.commit().await.unwrap();
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        run_jobs(&app).await;

        for who in ["admin", "admin2"] {
            let (status, inbox) = call(&app, "GET", "/me/inbox", who, None).await;
            assert_eq!(status, StatusCode::OK, "{inbox}");
            let rows = inbox["data"].as_array().unwrap();
            assert_eq!(rows.len(), 1, "{who}: {inbox}");
            assert_eq!(rows[0]["reason"], "security", "{inbox}");
            let body = rows[0]["body"].as_str().unwrap_or_default();
            assert!(body.contains("break-glass@example.com"), "{inbox}");
            assert!(body.contains("password_and_mfa"), "{inbox}");
        }
        let (_, alice) = call(&app, "GET", "/me/inbox", "alice", None).await;
        assert_eq!(alice["data"], json!([]), "not an administrator");
        let sent: Vec<String> = mails.sent().iter().map(|mail| mail.to.clone()).collect();
        assert!(sent.contains(&"admin@example.com".to_owned()), "{sent:?}");
        assert!(sent.contains(&"admin-two@example.com".to_owned()), "{sent:?}");
    })
    .await
    .unwrap();
}
