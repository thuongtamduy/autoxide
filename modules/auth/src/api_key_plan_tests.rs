//! Tính năng `auth.api_keys` theo gói: key tạo lúc gói còn tính năng rồi chờ duyệt, gói bỏ tính năng trước khi được
//! duyệt thì không duyệt được — duyệt kiểm gói như lúc tạo. Khách riêng `alpha` (khách mặc định không chịu gói). Cả
//! SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::http::test_support::PASSWORD;
use crate::role::RoleInput;
use crate::user::NewUser;

const TENANT: &str = "alpha";

/// Gói giả: có `auth.api_keys` khi `api_keys` bật, không hạn số nhân sự.
struct Plan {
    api_keys: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl Entitlements for Plan {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan = TenantEntitlements::default().set_limit("auth.members", None);
        if self.api_keys.load(Ordering::SeqCst) {
            plan = plan.enable_feature("auth.api_keys");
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

async fn send(
    app: &TestApp,
    method: Method,
    path: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request =
        app.request(method, path).header("autoxide-tenant", TENANT).header("authorization", bearer);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    let body = if response.text().is_empty() { Value::Null } else { response.json() };
    (status, body)
}

async fn login(app: &TestApp, email: &str) -> String {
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

#[tokio::test]
async fn goi_bo_tinh_nang_thi_khong_duyet_duoc_key_dang_cho() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let plan = Arc::new(Plan { api_keys: AtomicBool::new(true) });
        let provider: Arc<dyn Entitlements> = plan.clone();
        let mailer: Arc<dyn autoxide_kernel::unstable::mail::Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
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
        let eve = NewUser {
            email: "eve@alpha.example".to_owned(),
            name: "Eve".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let eve = services.users.create(&tenant, Actor::system(), eve).await.unwrap();
        let reader = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            grants: Vec::new(),
            name: "reader".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
        };
        let reader = services.roles.create(&tenant, Actor::system(), reader).await.unwrap();
        services.roles.set_user_roles(&tenant, Actor::system(), eve.id, vec![reader.id]).await.unwrap();

        let admin = login(&app, "boss@alpha.example").await;
        let setting = "/api/v1/kernel/settings/auth.api_keys.require_approval";
        let (status, body) = send(&app, Method::PUT, setting, &admin, Some(json!({"value": "true"}))).await;
        assert!(status.is_success(), "{body}");
        let staff = login(&app, "eve@alpha.example").await;
        let body = json!({"name": "report", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, made) = send(&app, Method::POST, "/api/v1/auth/api-keys", &staff, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(made["data"]["status"], "pending");
        let approve = format!("/api/v1/auth/all-api-keys/{}/approve", made["data"]["id"].as_str().unwrap());

        plan.api_keys.store(false, Ordering::SeqCst);
        let (status, refused) = send(&app, Method::POST, &approve, &admin, None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("feature_not_enabled")),
            "{refused}"
        );
        let (status, inbox) =
            send(&app, Method::GET, "/api/v1/auth/all-api-keys?status=pending", &admin, None).await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        assert_eq!(inbox["data"].as_array().unwrap().len(), 1, "key vẫn chờ: {inbox}");

        // Gói có lại tính năng: duyệt được.
        plan.api_keys.store(true, Ordering::SeqCst);
        let (status, approved) = send(&app, Method::POST, &approve, &admin, None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
    })
    .await
    .unwrap();
}
