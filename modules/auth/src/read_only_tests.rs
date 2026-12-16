//! Khách chỉ đọc (theo gói) mà khách của request lấy từ token (token SCIM, token trong link lời mời): ghi bị từ chối
//! `tenant_read_only` như khi request nêu khách; đọc vẫn được. Khách riêng `alpha` (khách mặc định không chịu gói).
//! Cả SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::http::test_support::PASSWORD;
use crate::scim::tests::{scim, scim_token, user_body};
use crate::user::NewUser;

pub(crate) const TENANT: &str = "alpha";

/// Gói giả: có SCIM, không hạn số nhân sự; `locked` → khách chỉ đọc.
#[derive(Default)]
pub(crate) struct Plan {
    pub locked: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl Entitlements for Plan {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan = TenantEntitlements::default()
            .enable_feature("auth.scim")
            .set_limit("auth.members", None);
        if self.locked.load(Ordering::SeqCst) {
            plan.access = TenantAccess::ReadOnly;
        }
        Ok(Arc::new(plan))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// App với khách `alpha` theo gói `plan`, và quản trị viên `boss@alpha.example` ở đó: trả app, service và header
/// `Authorization` của quản trị viên.
async fn setup(
    test: &TestDatabase,
    plan: Arc<Plan>,
) -> (TestApp, crate::testing::Services, String) {
    let services = crate::testing::services(test).await;
    let mailer: Arc<dyn autoxide_kernel::unstable::mail::Mailer> = services.mails.clone();
    let provider: Arc<dyn Entitlements> = plan;
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
        .setting("AUTOXIDE_AUTH_LOGIN_LINK", "true")
        .tenant(TENANT)
        .provide::<dyn autoxide_kernel::unstable::mail::Mailer>(mailer)
        .provide::<dyn Entitlements>(provider)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant(TENANT).await.unwrap();
    let boss = NewUser {
        email: "boss@alpha.example".to_owned(),
        name: "Boss".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
    crate::testing::admin_without_mfa(&tenant).await;
    let response = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", TENANT)
        .json(json!({"email": "boss@alpha.example", "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    let admin = format!("Bearer {}", response.json()["data"]["access_token"].as_str().unwrap());
    (app, services, admin)
}

#[tokio::test]
async fn scim_khach_chi_doc_doc_duoc_khong_ghi_duoc() {
    TestDatabase::run(async |test| {
        let plan = Arc::new(Plan::default());
        let (app, _, admin) = setup(test, plan.clone()).await;
        let token = scim_token(&app, &admin, Some(TENANT)).await;
        let (status, created) =
            scim(&app, "POST", "/Users", &token, Some(user_body("one@example.com", "one"))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["id"].as_str().unwrap().to_owned();

        plan.locked.store(true, Ordering::SeqCst);
        let (status, list) = scim(&app, "GET", "/Users", &token, None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let (status, body) =
            scim(&app, "POST", "/Users", &token, Some(user_body("two@example.com", "two"))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let (status, body) = scim(&app, "DELETE", &format!("/Users/{id}"), &token, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let group =
            json!({"schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"], "displayName": "G"});
        let (status, body) = scim(&app, "POST", "/Groups", &token, Some(group)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

        plan.locked.store(false, Ordering::SeqCst);
        let (status, list) = scim(&app, "GET", "/Users", &token, None).await;
        assert_eq!((status, list["totalResults"].clone()), (StatusCode::OK, json!(1)), "{list}");
    })
    .await
    .unwrap();
}

/// Token trong mail cuối (dạng `t<khách>.<phần thô>` của khách không mặc định).
pub(crate) fn link_token(services: &crate::testing::Services) -> String {
    let sent = services.mails.sent();
    let text = &sent.last().unwrap().text;
    text.split(|c: char| c.is_whitespace() || c == '=' || c == '"')
        .find(|word| {
            matches!(
                autoxide_kernel::unstable::tenancy::split_link_token(word),
                Some((Some(_), raw)) if raw.len() >= 32
            )
        })
        .unwrap()
        .to_owned()
}

async fn invite(
    app: &TestApp,
    services: &crate::testing::Services,
    admin: &str,
    email: &str,
) -> String {
    let roles = app
        .get("/api/v1/auth/roles")
        .header("authorization", admin)
        .header("autoxide-tenant", TENANT)
        .send()
        .await
        .unwrap()
        .json();
    let role = roles["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|role| role["name"] == "admin")
        .unwrap()["id"]
        .clone();
    let response = app
        .post("/api/v1/auth/invitations")
        .header("authorization", admin)
        .header("autoxide-tenant", TENANT)
        .json(json!({"email": email, "role_ids": [role]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::CREATED, "{}", response.json());
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    while worker.run_once().await.unwrap() > 0 {}
    link_token(services)
}

async fn accept(app: &TestApp, token: &str) -> (StatusCode, Value) {
    // Không header khách: khách lấy từ token.
    let body = json!({"token": token, "name": "New", "password": "a long and unusual passphrase"});
    let response = app.post("/api/v1/auth/invitations/accept").json(body).send().await.unwrap();
    (response.status_code(), response.json())
}

#[tokio::test]
async fn nhan_loi_moi_khach_chi_doc_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let plan = Arc::new(Plan::default());
        let (app, services, admin) = setup(test, plan.clone()).await;
        let first = invite(&app, &services, &admin, "first@example.com").await;
        let second = invite(&app, &services, &admin, "second@example.com").await;
        assert_ne!(first, second);

        plan.locked.store(true, Ordering::SeqCst);
        let (status, body) = accept(&app, &first).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("tenant_read_only")),
            "{body}"
        );
        let tenant = app.tenant(TENANT).await.unwrap();
        let found = services.users.find_by_email(&tenant, "first@example.com").await.unwrap();
        assert!(found.is_none());

        plan.locked.store(false, Ordering::SeqCst);
        let (status, body) = accept(&app, &second).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

/// Xin link đăng nhập cho `email` ở khách `alpha`, chạy job gửi mail: trả token trong mail.
async fn login_link(app: &TestApp, services: &crate::testing::Services, email: &str) -> String {
    let response = app
        .post("/api/v1/auth/login/link")
        .header("autoxide-tenant", TENANT)
        .json(json!({"email": email}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::ACCEPTED, "{}", response.json());
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    while worker.run_once().await.unwrap() > 0 {}
    link_token(services)
}

async fn open_link(app: &TestApp, token: &str) -> (StatusCode, Value) {
    // Không header khách: khách lấy từ token.
    let response = app
        .post("/api/v1/auth/login/link/confirm")
        .json(json!({"token": token}))
        .send()
        .await
        .unwrap();
    (response.status_code(), response.json())
}

/// Link đăng nhập mở ở khách chỉ đọc: tài khoản chưa xác minh email thì link không nhận tài khoản (đổi dữ liệu của
/// khách) — từ chối `tenant_read_only`, link còn nguyên và dùng được khi khách ghi được lại; tài khoản đã xác minh vẫn
/// đăng nhập được như `/login`.
#[tokio::test]
async fn link_dang_nhap_khach_chi_doc_khong_nhan_tai_khoan() {
    TestDatabase::run(async |test| {
        let plan = Arc::new(Plan::default());
        let (app, services, _) = setup(test, plan.clone()).await;
        let tenant = app.tenant(TENANT).await.unwrap();
        let fresh = NewUser {
            email: "fresh@alpha.example".to_owned(),
            name: "Fresh".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let fresh = services.users.create(&tenant, Actor::system(), fresh).await.unwrap();
        assert!(fresh.email_verified_at.is_none());
        let unverified = login_link(&app, &services, "fresh@alpha.example").await;
        // Quản trị viên đã đăng nhập (dù chưa xác minh email): cho email của họ đã xác minh để thử đường đăng nhập thường.
        let boss =
            services.users.find_by_email(&tenant, "boss@alpha.example").await.unwrap().unwrap();
        crate::user::entity_for_tests::verify_email(&tenant, boss.id).await;
        let verified = login_link(&app, &services, "boss@alpha.example").await;

        plan.locked.store(true, Ordering::SeqCst);
        let (status, body) = open_link(&app, &unverified).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("tenant_read_only")),
            "{body}"
        );
        let found = services.users.get(&tenant, fresh.id).await.unwrap().unwrap();
        assert!(found.email_verified_at.is_none(), "không đổi tài khoản khi khách chỉ đọc");
        let (status, body) = open_link(&app, &verified).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        plan.locked.store(false, Ordering::SeqCst);
        let (status, body) = open_link(&app, &unverified).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let found = services.users.get(&tenant, fresh.id).await.unwrap().unwrap();
        assert!(found.email_verified_at.is_some());
    })
    .await
    .unwrap();
}
