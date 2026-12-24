//! Duyệt và dùng API key: gói bỏ tính năng `auth.api_keys` thì key đang chờ không duyệt được và key đang chạy ngừng
//! (kiểm gói như lúc tạo); phiên người duyệt kết thúc giữa lúc xác thực và lúc ghi thì không duyệt. Khách riêng `alpha`
//! (khách mặc định không chịu gói). Cả SQLite và Postgres.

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

struct Setup {
    app: TestApp,
    services: crate::testing::Services,
    tenant: autoxide_kernel::tenancy::TenantContext,
    plan: Arc<Plan>,
    boss: uuid::Uuid,
    /// `Authorization` của quản trị viên (người duyệt).
    admin: String,
    /// Key của Eve vừa tạo, đang chờ duyệt.
    key: Value,
}

/// Khách `alpha` bật bước duyệt key; quản trị viên Boss; Eve (chỉ `auth.users.read`) vừa tạo một key đang chờ duyệt.
async fn setup(test: &TestDatabase) -> Setup {
    let services = crate::testing::services(test).await;
    let plan = Arc::new(Plan { api_keys: AtomicBool::new(true) });
    let provider: Arc<dyn Entitlements> = plan.clone();
    let mailer: Arc<dyn autoxide_kernel::mail::Mailer> = services.mails.clone();
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
        .tenant(TENANT)
        .provide::<dyn autoxide_kernel::mail::Mailer>(mailer)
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
    let boss =
        services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
    crate::testing::admin_without_mfa(&tenant).await;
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
    let (status, body) =
        send(&app, Method::PUT, setting, &admin, Some(json!({"value": "true"}))).await;
    assert!(status.is_success(), "{body}");
    let staff = login(&app, "eve@alpha.example").await;
    let body =
        json!({"name": "report", "permissions": ["auth.users.read"], "current_password": PASSWORD});
    let (status, made) =
        send(&app, Method::POST, "/api/v1/auth/api-keys", &staff, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["data"]["status"], "pending");
    Setup { app, services, tenant, plan, boss: boss.id, admin, key: made["data"].clone() }
}

fn approve_path(key: &Value) -> String {
    format!("/api/v1/auth/all-api-keys/{}/approve", key["id"].as_str().unwrap())
}

#[tokio::test]
async fn goi_bo_tinh_nang_thi_khong_duyet_duoc_key_dang_cho() {
    TestDatabase::run(async |test| {
        let Setup { app, plan, admin, key, .. } = setup(test).await;
        let approve = approve_path(&key);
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
        // Số liệu tổng quan: người duyệt thấy đúng số đó; người không duyệt được thì không có con số.
        let figures = "/api/v1/kernel/figures";
        let waiting = |body: &Value| -> Vec<i64> {
            let all = body["data"].as_array().unwrap().iter();
            all.filter(|figure| figure["id"] == "auth.pending_api_keys")
                .map(|figure| figure["count"].as_i64().unwrap())
                .collect()
        };
        let (_, shown) = send(&app, Method::GET, figures, &admin, None).await;
        assert_eq!(waiting(&shown), [1], "{shown}");
        let staff = login(&app, "eve@alpha.example").await;
        let (_, shown) = send(&app, Method::GET, figures, &staff, None).await;
        assert!(waiting(&shown).is_empty(), "{shown}");

        // Gói có lại tính năng: duyệt được.
        plan.api_keys.store(true, Ordering::SeqCst);
        let (status, approved) = send(&app, Method::POST, &approve, &admin, None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
    })
    .await
    .unwrap();
}

/// Key đã duyệt đang chạy: gói bỏ tính năng thì key ngừng với lỗi nói rõ lý do, `credential_active` thôi coi key còn
/// hiệu lực; gói có lại thì key chạy lại.
#[tokio::test]
async fn goi_bo_tinh_nang_thi_key_dang_chay_ngung() {
    TestDatabase::run(async |test| {
        let Setup { app, tenant, plan, admin, key, .. } = setup(test).await;
        let (status, approved) = send(&app, Method::POST, &approve_path(&key), &admin, None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let bearer = format!("Bearer {}", key["key"].as_str().unwrap());
        let (status, body) = send(&app, Method::GET, "/api/v1/auth/users", &bearer, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Thứ chạy thay key (webhook có chủ là key…) hỏi `credential_active`: theo gói như chính key.
        let authenticator =
            app.modules().api::<dyn autoxide_kernel::unstable::access::Authenticator>().unwrap();
        let id = uuid::Uuid::parse_str(key["id"].as_str().unwrap()).unwrap();
        assert!(authenticator.credential_active(&tenant, id).await.unwrap());

        plan.api_keys.store(false, Ordering::SeqCst);
        let (status, refused) = send(&app, Method::GET, "/api/v1/auth/users", &bearer, None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("feature_not_enabled")),
            "{refused}"
        );
        assert!(!authenticator.credential_active(&tenant, id).await.unwrap(), "gói bỏ tính năng");
        plan.api_keys.store(true, Ordering::SeqCst);
        let (status, body) = send(&app, Method::GET, "/api/v1/auth/users", &bearer, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(authenticator.credential_active(&tenant, id).await.unwrap());
    })
    .await
    .unwrap();
}

/// Phiên người duyệt kết thúc (đổi mật khẩu) giữa lúc xác thực request và lúc ghi — bản đọc trễ còn thấy phiên sống:
/// không duyệt, key vẫn chờ.
#[tokio::test]
async fn phien_nguoi_duyet_vua_ket_thuc_thi_khong_duyet() {
    TestDatabase::run(async |test| {
        let Setup { app, services, tenant, boss, admin, key, .. } = setup(test).await;
        test.freeze_reads(app.database()).await.unwrap();
        services
            .users
            .write_password(
                &tenant,
                Actor::user(boss),
                boss,
                "new_password",
                "a long and unusual passphrase".to_owned(),
                crate::user::PasswordWrite::Change,
            )
            .await
            .unwrap();
        let (status, refused) = send(&app, Method::POST, &approve_path(&key), &admin, None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended")),
            "{refused}"
        );
        use crate::api_key::entity::KeyRow;
        use autoxide_kernel::db::Queries as _;
        let id = uuid::Uuid::parse_str(key["id"].as_str().unwrap()).unwrap();
        let read = tenant.db().read_latest();
        let row = read.find::<KeyRow>().filter(KeyRow::ID.eq(id)).one().await.unwrap().unwrap();
        assert_eq!(row.status, "pending");
    })
    .await
    .unwrap();
}
