//! Hạn mức số nhân sự khi nhận lời mời: chỗ của người nhận được đối chiếu với role THẬT sau khi nhận, như mọi lần đổi
//! role (`settle_member`) — không chỉ dựa vào "đã có role chưa" đọc trước transaction (một lần gỡ role đồng thời có thể
//! đã trả chỗ). Cả SQLite và Postgres.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::mail::Mailer;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use crate::http::test_support::{PASSWORD, call_with};
use crate::read_only_tests::TENANT;
use crate::user::NewUser;

/// Gói giả không giới hạn, ghi lại mọi lần giữ / xác nhận / trả chỗ (`<việc> <mã chỗ>`).
#[derive(Default)]
struct Ledger {
    calls: Mutex<Vec<String>>,
    /// Chỗ đang giữ.
    held: Mutex<BTreeSet<String>>,
}

impl Ledger {
    fn note(&self, action: &str, reference: &str) {
        self.calls.lock().unwrap().push(format!("{action} {reference}"));
    }
}

#[autoxide_kernel::async_trait]
impl Entitlements for Ledger {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default().set_limit("auth.members", Some(100))))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, reference: &str) -> Result<(), Error> {
        self.note("reserve", reference);
        self.held.lock().unwrap().insert(reference.to_owned());
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, reference: &str) -> Result<(), Error> {
        self.note("confirm", reference);
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, reference: &str) -> Result<(), Error> {
        self.note("release", reference);
        self.held.lock().unwrap().remove(reference);
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// Gọi `method /api/v1/auth{path}` ở khách `alpha` (khách mặc định không chịu gói), với `authorization`.
async fn at_alpha(
    app: &TestApp,
    method: &str,
    path: &str,
    authorization: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let headers = [("authorization", authorization), ("autoxide-tenant", TENANT)];
    let (status, _, answer) = call_with(app, method, path, &headers, body).await;
    (status, answer)
}

/// Đăng nhập `email` ở khách `alpha`: trả header `Authorization`.
async fn sign_in(app: &TestApp, email: &str) -> String {
    let response = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", TENANT)
        .json(json!({"email": email, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
    format!("Bearer {}", response.json()["data"]["access_token"].as_str().unwrap())
}

/// ada đã giữ một role (nên "chưa là nhân sự" đọc trước transaction là sai): nhận lời mời thì chỗ của ada vẫn được giữ
/// và xác nhận theo role thật sau khi nhận.
#[tokio::test]
async fn nhan_loi_moi_doi_chieu_cho_theo_role_that() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(Ledger::default());
        let provided: Arc<dyn Entitlements> = ledger.clone();
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
            .tenant(TENANT)
            .provide::<dyn Mailer>(mailer)
            .provide::<dyn Entitlements>(provided)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant(TENANT).await.unwrap();
        let root = NewUser {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&tenant, Actor::system(), root, true).await.unwrap();
        crate::testing::admin_without_mfa(&tenant).await;
        let ada = NewUser {
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let ada = services.users.create(&tenant, Actor::system(), ada).await.unwrap();
        let admin = sign_in(&app, "root@example.com").await;
        let mut roles = Vec::new();
        for name in ["first", "second"] {
            let body = json!({"name": name, "permissions": ["auth.roles.read"]});
            let (status, role) = at_alpha(&app, "POST", "/roles", &admin, Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{role}");
            roles.push(role["data"]["id"].as_str().unwrap().to_owned());
        }
        let path = format!("/users/{}/roles", ada.id);
        let body = json!({"role_ids": [roles[0]]});
        let (status, saved) = at_alpha(&app, "PUT", &path, &admin, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let body = json!({"email": "ada@example.com", "role_ids": [roles[1]]});
        let (status, invited) = at_alpha(&app, "POST", "/invitations", &admin, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{invited}");
        let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
        while worker.run_once().await.unwrap() > 0 {}
        let token = crate::read_only_tests::link_token(&services);

        ledger.calls.lock().unwrap().clear();
        let session = sign_in(&app, "ada@example.com").await;
        let body = json!({"token": token});
        let (status, accepted) =
            at_alpha(&app, "POST", "/invitations/accept", &session, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{accepted}");
        let seat = crate::role::member_reference(ada.id);
        let calls = ledger.calls.lock().unwrap().clone();
        assert!(calls.contains(&format!("confirm {seat}")), "{calls:?}");
        assert!(!calls.contains(&format!("release {seat}")), "{calls:?}");
    })
    .await
    .unwrap();
}

/// Người đã có tài khoản mà chưa giữ role nào nhận cùng một lời mời hai lần cùng lúc: một lượt được, lượt kia bị từ chối mà
/// không trả mất chỗ của lượt được.
#[tokio::test]
async fn nhan_loi_moi_hai_lan_cung_luc_giu_dung_cho() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(Ledger::default());
        let provided: Arc<dyn Entitlements> = ledger.clone();
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
            .tenant(TENANT)
            .provide::<dyn Mailer>(mailer)
            .provide::<dyn Entitlements>(provided)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant(TENANT).await.unwrap();
        let person = async |email: &str, admin: bool| {
            let input = NewUser {
                email: email.to_owned(),
                name: "Someone".to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            let users = &services.users;
            users.create_with_roles(&tenant, Actor::system(), input, admin).await.unwrap().id
        };
        person("root@example.com", true).await;
        crate::testing::admin_without_mfa(&tenant).await;
        let admin = sign_in(&app, "root@example.com").await;
        let body = json!({"name": "reader", "permissions": ["auth.roles.read"]});
        let (_, role) = at_alpha(&app, "POST", "/roles", &admin, Some(body)).await;
        for round in 0..4 {
            let email = format!("ada-{round}@example.com");
            let ada = person(&email, false).await;
            let body = json!({"email": email, "role_ids": [role["data"]["id"]]});
            let (status, invited) =
                at_alpha(&app, "POST", "/invitations", &admin, Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{invited}");
            let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
            while worker.run_once().await.unwrap() > 0 {}
            let body = json!({"token": crate::read_only_tests::link_token(&services)});
            let session = sign_in(&app, &email).await;
            let accept =
                || at_alpha(&app, "POST", "/invitations/accept", &session, Some(body.clone()));
            let (a, b) = tokio::join!(accept(), accept());
            let mut statuses = [a.0.as_u16(), b.0.as_u16()];
            statuses.sort_unstable();
            assert_eq!(statuses, [200, 400], "{} {}", a.1, b.1);
            let seat = crate::role::member_reference(ada);
            let calls = ledger.calls.lock().unwrap().clone();
            assert!(ledger.held.lock().unwrap().contains(&seat), "round {round}: {calls:?}");
        }
    })
    .await
    .unwrap();
}
