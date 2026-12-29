//! Nhân sự nền tảng thao tác ở một khách bằng lần cấp hỗ trợ: cùng API, chỉ thêm header `Autoxide-Tenant`. Thay đổi thuộc về khách đó (audit của
//! nó thấy "vào bằng lần cấp hỗ trợ" kèm ID lần cấp); thu hồi có hiệu lực ngay request kế. Cả SQLite và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery staple";

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-support-{}", uuid::Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .tenant("shop")
        .module(autoxide_mail::module())
        .module(autoxide_auth::module())
        .module(autoxide_audit::module())
        .build()
        .await
        .unwrap()
}

async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    token: Option<&str>,
    tenant: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request =
        app.request(method, &format!("/api/v1/auth{path}")).header("autoxide-tenant", tenant);
    if let Some(token) = token {
        request = request.token(token);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    (status, if response.body().is_empty() { Value::Null } else { response.json() })
}

async fn sign_in(app: &TestApp, email: &str) -> String {
    let body = json!({"email": email, "password": PASSWORD});
    let (status, answer) = call(app, Method::POST, "/login", None, "default", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["data"]["access_token"].as_str().unwrap().to_owned()
}

/// Khách `shop` cho nền tảng vào hỗ trợ, và `boss` (quản trị nền tảng) cấp cho `staff` vào đó với role `role`, hai giờ. Trả về ID lần cấp.
pub(super) async fn allow(
    app: &TestApp,
    shop: &TenantContext,
    boss: &str,
    staff: uuid::Uuid,
    role: &Value,
) -> String {
    let owner = NewAccount::new("owner@shop.example".to_owned(), "Owner".to_owned())
        .password(Some(PASSWORD.to_owned()))
        .admin(true);
    app.api::<dyn Accounts>().unwrap().create(shop, owner).await.unwrap();
    let owner =
        super::usable::kit::admin_login_in(app, shop.slug(), "owner@shop.example", PASSWORD).await;
    let mode = Some(json!({"mode": "standing"}));
    let (status, body) =
        call(app, Method::PUT, "/support-access/mode", Some(&owner), shop.slug(), mode).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let grant = json!({
        "tenant_id": shop.id().as_uuid(), "staff_user_id": staff, "role_id": role,
        "basis": "support", "reason": "The customer asked for help", "hours": 2,
    });
    let (status, body) =
        call(app, Method::POST, "/support-grants", Some(boss), "default", Some(grant)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["data"]["id"].as_str().unwrap().to_owned()
}

/// Dòng audit của khách `tenant`: hành động, rồi `details` (đường vào) liền với `after` (giá trị mới).
async fn audit(tenant: &TenantContext) -> Vec<(String, String)> {
    let read = tenant.database().read();
    let rows = read
        .query_all_raw(autoxide_kernel::database::statement(
            read.get_database_backend(),
            "SELECT action, COALESCE(details, '') || COALESCE(\"after\", '') AS details \
             FROM audit_entry WHERE tenant_id = $1 ORDER BY id",
            [tenant.id().as_uuid().into()],
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|row| {
            let action: String = row.try_get("", "action").unwrap();
            (action, row.try_get("", "details").unwrap())
        })
        .collect()
}

#[tokio::test]
async fn nhan_su_nen_tang_lam_viec_o_mot_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (platform, shop) = (app.default_tenant(), app.tenant("shop").await.unwrap());
        let accounts = app.api::<dyn Accounts>().unwrap();
        let mut ids = Vec::new();
        for (email, admin) in [("boss@platform.example", true), ("agent@platform.example", false)] {
            let account = NewAccount::new(email.to_owned(), email.to_owned())
                .password(Some(PASSWORD.to_owned()))
                .admin(admin);
            ids.push(accounts.create(&platform, account).await.unwrap().id);
        }
        let boss =
            super::usable::kit::admin_login_in(&app, "default", "boss@platform.example", PASSWORD)
                .await;
        let role = json!({"name": "ops", "permissions": ["auth.roles.read", "auth.roles.manage"]});
        let (status, role) =
            call(&app, Method::POST, "/roles", Some(&boss), "default", Some(role)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let role = role["data"]["id"].clone();
        let agent = sign_in(&app, "agent@platform.example").await;
        let new_role = |name: &str| json!({"name": name, "permissions": ["auth.roles.read"]});

        // Chưa cấp: không vào được khách.
        let (status, _) =
            call(&app, Method::POST, "/roles", Some(&agent), "shop", Some(new_role("x"))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let grant = allow(&app, &shop, &boss, ids[1], &role).await;
        let (status, created) =
            call(&app, Method::POST, "/roles", Some(&agent), "shop", Some(new_role("cashier")))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let (_, listed) = call(&app, Method::GET, "/roles", Some(&agent), "shop", None).await;
        assert!(listed["data"].as_array().unwrap().iter().any(|role| role["name"] == "cashier"));
        let (_, here) = call(&app, Method::GET, "/roles", Some(&boss), "default", None).await;
        assert!(!here["data"].as_array().unwrap().iter().any(|role| role["name"] == "cashier"));

        while app.deliver_events().await.unwrap() > 0 {}
        // Audit của khách: việc làm mang đường vào "hỗ trợ" và ID lần cấp; audit của nền tảng không có việc đó.
        let theirs = audit(&shop).await;
        let (_, details) = theirs
            .iter()
            .find(|(action, details)| action == "auth.role_created" && details.contains("cashier"))
            .unwrap();
        assert!(details.contains("\"support\"") && details.contains(&grant), "{details}");
        assert!(!audit(&platform).await.iter().any(|(_, details)| details.contains("cashier")));

        // Thu hồi có hiệu lực ngay request kế.
        let path = format!("/support-grants/{grant}?tenant_id={}", shop.id().as_uuid());
        let (status, body) = call(&app, Method::DELETE, &path, Some(&boss), "default", None).await;
        assert!(status.is_success(), "{body}");
        let (status, _) =
            call(&app, Method::POST, "/roles", Some(&agent), "shop", Some(new_role("late"))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}
