//! Quyền vào hỗ trợ của nhân sự nền tảng, qua REST với module
//! `auth` thật (khách nền tảng + một khách), cả SQLite và Postgres.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::mail::Mailer;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::role::RoleInput;
use crate::user::NewUser;

const PASSWORD: &str = "correct horse battery staple";

pub(crate) struct Setup {
    pub(crate) app: TestApp,
    pub(crate) shop: TenantContext,
    pub(crate) platform_admin: String,
    pub(crate) shop_admin: String,
    pub(crate) agent: String,
    pub(crate) agent_id: uuid::Uuid,
    pub(crate) role_id: uuid::Uuid,
}

async fn person(
    services: &crate::testing::Services,
    tenant: &TenantContext,
    email: &str,
) -> uuid::Uuid {
    let input = NewUser {
        email: email.to_owned(),
        name: email.to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(tenant, Actor::system(), input).await.unwrap().id
}

/// Chạy hết event và job đang chờ (event hỗ trợ tới khách qua bộ chuyển ở outbox khách nền tảng).
pub(crate) async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap();
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..10 {
        let events = dispatcher.run_once().await.unwrap();
        if worker.run_once().await.unwrap() + events == 0 {
            break;
        }
    }
}

async fn sign_in(app: &TestApp, slug: Option<&str>, email: &str) -> String {
    let body = json!({"email": email, "password": PASSWORD});
    let mut request = app.post("/api/v1/auth/login");
    if let Some(slug) = slug {
        request = request.header("autoxide-tenant", slug);
    }
    let response = request.json(body).send().await.unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
    response.json()["data"]["access_token"].as_str().unwrap().to_owned()
}

/// Như [`setup_in`], khách `shop` ở chế độ `standing` (cấp thẳng được).
pub(crate) async fn setup(test: &TestDatabase) -> (Setup, crate::testing::Services) {
    let (setup, services) = setup_in(test).await;
    set_mode(&setup, "standing").await;
    (setup, services)
}

/// Chủ khách `shop` đặt chế độ vào hỗ trợ.
pub(crate) async fn set_mode(setup: &Setup, mode: &str) {
    let body = json!({ "mode": mode });
    let (status, answer) =
        call(setup, "PUT", "/support-access/mode", &setup.shop_admin, None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

/// Khách nền tảng (`boss` quản trị, `agent` nhân sự) và khách `shop` (`owner` quản trị) ở chế độ mặc định
/// (`per_request`); role `support` của khách nền tảng chỉ có `auth.end_users.read`.
pub(crate) async fn setup_in(test: &TestDatabase) -> (Setup, crate::testing::Services) {
    let services = crate::testing::services(test).await;
    let mailer: Arc<dyn Mailer> = services.mails.clone();
    let app = TestApp::builder(test)
        .tenant("shop")
        .provide::<dyn Mailer>(mailer)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let platform = services.tenant.clone();
    let shop = app.tenant("shop").await.unwrap();
    let boss = person(&services, &platform, "boss@platform.example").await;
    let agent_id = person(&services, &platform, "agent@platform.example").await;
    let owner = person(&services, &shop, "owner@shop.example").await;
    for (tenant, user) in [(&platform, boss), (&shop, owner)] {
        let write = tenant.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, tenant, user).await.unwrap();
        write.commit().await.unwrap();
        crate::testing::admin_without_mfa(tenant).await;
    }
    let role = RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: "support".to_owned(),
        description: String::new(),
        permissions: vec!["auth.end_users.read".to_owned()],
        grants: Vec::new(),
    };
    let role_id = services.roles.create(&platform, Actor::system(), role).await.unwrap().id;
    let setup = Setup {
        platform_admin: sign_in(&app, Some("default"), "boss@platform.example").await,
        shop_admin: sign_in(&app, Some("shop"), "owner@shop.example").await,
        agent: sign_in(&app, Some("default"), "agent@platform.example").await,
        app,
        shop,
        agent_id,
        role_id,
    };
    (setup, services)
}

pub(crate) async fn call(
    setup: &Setup,
    method: &str,
    path: &str,
    token: &str,
    tenant: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request = setup.app.request(method, &format!("/api/v1/auth{path}")).token(token);
    if let Some(tenant) = tenant {
        request = request.header("autoxide-tenant", tenant);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    (status, if response.body().is_empty() { Value::Null } else { response.json() })
}

/// `SupportService` dựng tay cho test gọi thẳng service (kết quả duyệt, lượt quét, tắt hỗ trợ).
pub(crate) fn service(
    setup: &Setup,
    services: &crate::testing::Services,
) -> crate::support::SupportService {
    crate::support::SupportService {
        tenants: setup.app.tenant_directory(&crate::testing::manifest()),
        outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        max_hours: 8,
        catalog: services.roles.catalog().clone(),
        jobs: autoxide_kernel::job::JobQueue::new("auth"),
        mfa_policy: Default::default(),
    }
}

pub(crate) fn grant_body(setup: &Setup, basis: &str, hours: u32) -> Value {
    json!({
        "tenant_id": setup.shop.id().as_uuid(),
        "staff_user_id": setup.agent_id,
        "role_id": setup.role_id,
        "basis": basis,
        "reason": "Customer asked for help with their accounts",
        "legal_reference": if basis == "legal_request" { json!("123/QĐ-CA") } else { Value::Null },
        "hours": hours,
    })
}

#[tokio::test]
async fn ho_tro_het_han_thi_mat_quyen() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup(test).await;
        // Nhân sự nền tảng không vào được dữ liệu khách nếu không có lần cấp.
        let (status, _) = call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, too_long) = call(
            &setup,
            "POST",
            "/support-grants",
            &setup.platform_admin,
            None,
            Some(grant_body(&setup, "support", 99)),
        )
        .await;
        assert_eq!(
            (status, too_long["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("auth.support_duration_exceeded"))
        );
        let (status, granted) = call(
            &setup,
            "POST",
            "/support-grants",
            &setup.platform_admin,
            None,
            Some(grant_body(&setup, "support", 2)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let id = granted["data"]["id"].as_str().unwrap().to_owned();

        let (status, listed) =
            call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let (_, tenants) = call(&setup, "GET", "/me/tenants", &setup.agent, None, None).await;
        assert_eq!(tenants["data"][1]["access"], "support", "{tenants}");
        // Ở khách đang vào: `GET /me` trả tài khoản (của khách nền tảng) và permission ở khách
        // này, kèm cách vào; membership ở khách này: rỗng.
        let (status, me) = call(&setup, "GET", "/me", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!(me["data"]["email"], "agent@platform.example");
        assert_eq!(me["data"]["access"], "support");
        assert_eq!(me["data"]["tenant_id"], json!(setup.shop.id().as_uuid()));
        assert!(me["data"]["home_tenant_id"].is_string(), "{me}");
        assert_eq!(me["data"]["permissions"], json!(["auth.end_users.read"]));
        let (status, mine) =
            call(&setup, "GET", "/me/memberships", &setup.agent, Some("shop"), None).await;
        assert_eq!((status, mine["data"].clone()), (StatusCode::OK, json!([])), "{mine}");
        let (_, own) = call(&setup, "GET", "/me", &setup.agent, None, None).await;
        assert_eq!(
            (own["data"]["access"].as_str(), own["data"]["home_tenant_id"].clone()),
            (Some("direct"), Value::Null)
        );

        // Khách thấy lần cấp và lần vào đầu, trong audit của mình.
        let (_, seen) = call(&setup, "GET", "/support-access", &setup.shop_admin, None, None).await;
        assert_eq!(seen["data"][0]["id"], id.as_str(), "{seen}");
        assert!(seen["data"][0]["first_used_at"].is_string());
        settle(&setup.app).await;
        let names: Vec<String> = setup
            .shop
            .db()
            .read()
            .sql("SELECT name FROM auth_events WHERE tenant_id = :tenant ORDER BY id")
            .all::<(String,)>()
            .await
            .unwrap()
            .into_iter()
            .map(|(name,)| name)
            .collect();
        assert!(names.contains(&"auth.support_access_granted".to_owned()), "{names:?}");
        assert!(names.contains(&"auth.support_access_started".to_owned()), "{names:?}");

        // Hết hạn: request kế bị từ chối.
        let expire =
            autoxide_testkit::all_tenants(setup.app.database()).begin_write().await.unwrap();
        expire
            .sql("UPDATE auth_support_grant SET expires_at = :expires WHERE id = :id")
            .bind("expires", Timestamp::now() - Duration::from_mins(1))
            .bind("id", uuid::Uuid::parse_str(&id).unwrap())
            .execute()
            .await
            .unwrap();
        expire.commit().await.unwrap();
        let (status, _) = call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_tu_thu_hoi_tru_yeu_cau_co_tham_quyen() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup(test).await;
        let (_, granted) = call(
            &setup,
            "POST",
            "/support-grants",
            &setup.platform_admin,
            None,
            Some(grant_body(&setup, "support", 2)),
        )
        .await;
        let id = granted["data"]["id"].as_str().unwrap().to_owned();
        // Khách thấy tên nhân sự được vào (chỉ tên, không email riêng).
        assert_eq!(granted["data"]["staff_name"], "agent@platform.example", "{granted}");
        let (status, seen) =
            call(&setup, "GET", "/support-access", &setup.shop_admin, None, None).await;
        assert_eq!(status, StatusCode::OK, "{seen}");
        assert_eq!(seen["data"][0]["staff_name"], "agent@platform.example");
        let (status, revoked) =
            call(&setup, "DELETE", &format!("/support-access/{id}"), &setup.shop_admin, None, None)
                .await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
        assert_eq!(revoked["data"]["revoked_by_tenant"], true);
        let (status, _) = call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "thu hồi có hiệu lực ngay");

        let (status, legal) = call(
            &setup,
            "POST",
            "/support-grants",
            &setup.platform_admin,
            None,
            Some(grant_body(&setup, "legal_request", 2)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{legal}");
        let id = legal["data"]["id"].as_str().unwrap().to_owned();
        let (status, refused) =
            call(&setup, "DELETE", &format!("/support-access/{id}"), &setup.shop_admin, None, None)
                .await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.support_grant_legal_request"))
        );
        // Nền tảng thu hồi được.
        let path = format!("/support-grants/{id}?tenant_id={}", setup.shop.id().as_uuid());
        let (status, _) = call(&setup, "DELETE", &path, &setup.platform_admin, None, None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_tat_ho_tro_chi_con_yeu_cau_co_tham_quyen() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup(test).await;
        set_mode(&setup, "disabled").await;
        let support = service(&setup, &services);
        let boss = autoxide_kernel::access::Principal::with_all_permissions(uuid::Uuid::now_v7())
            .in_tenant(services.tenant.id());
        let input = |basis: &str| crate::support::NewSupportGrant {
            tenant_id: setup.shop.id().as_uuid(),
            staff_user_id: setup.agent_id,
            role_id: setup.role_id,
            basis: basis.to_owned(),
            reason: "Investigation of a reported fraud".to_owned(),
            legal_reference: Some("45/YC-CA".to_owned()),
            hours: 2,
            scope: "write".to_owned(),
            withhold_notice: false,
        };
        let refused = support.grant(&boss, input("support")).await.unwrap_err();
        assert_eq!(refused.code(), "auth.support_access_disabled");
        support.grant(&boss, input("legal_request")).await.unwrap();
        let agent = autoxide_kernel::access::Principal::new(setup.agent_id, [])
            .in_tenant(services.tenant.id());
        let entered = support
            .enter(&agent, &setup.shop, &crate::role::conditions::RequestFacts::new(None))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entered.access().as_str(), "support");
        assert!(entered.allows("auth.end_users.read"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nhan_su_nen_tang_xem_va_thu_hoi_lan_cap() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup(test).await;
        let shop = setup.shop.id().as_uuid();
        let (status, granted) = call(
            &setup,
            "POST",
            "/support-grants",
            &setup.platform_admin,
            None,
            Some(grant_body(&setup, "support", 2)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let id = granted["data"]["id"].as_str().unwrap().to_owned();

        // Quản trị của khách thường có mọi permission (kể cả `auth.support.grant`) nhưng không phải
        // nhân sự nền tảng: không xem, không thu hồi, không dò cài đặt của khách khác.
        for (method, path) in [
            ("GET", "/support-grants".to_owned()),
            ("GET", format!("/support-grants?tenant_id={shop}")),
            ("GET", format!("/support-grants/allowed?tenant_id={shop}")),
            ("DELETE", format!("/support-grants/{id}?tenant_id={shop}")),
        ] {
            let (status, body) = call(&setup, method, &path, &setup.shop_admin, None, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
            assert_eq!(body["code"], "auth.support_platform_only");
        }

        // Nhân sự nền tảng: danh sách mọi khách (không cần `tenant_id`), và biết trước khách có cho
        // vào để hỗ trợ không.
        let (status, all) =
            call(&setup, "GET", "/support-grants", &setup.platform_admin, None, None).await;
        assert_eq!(status, StatusCode::OK, "{all}");
        assert_eq!(all["data"][0]["id"], id.as_str());
        let path = format!("/support-grants/allowed?tenant_id={shop}");
        let (status, allowed) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(status, StatusCode::OK, "{allowed}");
        assert_eq!(allowed["data"], json!({"tenant_id": shop, "mode": "standing"}));
        let unknown = uuid::Uuid::now_v7();
        let path = format!("/support-grants/allowed?tenant_id={unknown}");
        let (status, _) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Trần thời hạn có trong cấu hình cho giao diện.
        let config = setup.app.get("/api/v1/kernel/client-config").send().await.unwrap().json();
        assert!(config["data"]["auth"]["support_access_max_hours"].as_u64().is_some(), "{config}");
    })
    .await
    .unwrap();
}

/// Nhân sự nền tảng có membership có điều kiện IP ở khách nền tảng: ngoài dải thì lần cấp hỗ trợ (kể cả cấp thẳng)
/// không cho vào khách; trong dải thì vào được. Trước đây lần cấp bỏ qua điều kiện.
#[tokio::test]
async fn vao_ho_tro_theo_dieu_kien_membership_o_khach_nen_tang() {
    use crate::role::conditions::RequestFacts;
    TestDatabase::run(async |test| {
        let (setup, services) = setup(test).await;
        let (status, granted) = call(
            &setup,
            "POST",
            "/support-grants",
            &setup.platform_admin,
            None,
            Some(grant_body(&setup, "support", 2)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let memberships = json!({"memberships": [{
            "org_id": services.tenant.id().as_uuid(),
            "role_ids": [setup.role_id],
            "conditions": {"allowed_ips": ["203.0.113.0/24"]},
        }]});
        let path = format!("/users/{}/memberships", setup.agent_id);
        let (status, saved) =
            call(&setup, "PUT", &path, &setup.platform_admin, None, Some(memberships)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let support = service(&setup, &services);
        let agent = autoxide_kernel::access::Principal::new(setup.agent_id, [])
            .in_tenant(services.tenant.id());
        let from = |ip: &str| RequestFacts::new(Some(ip.parse().unwrap()));
        let outside = support.enter(&agent, &setup.shop, &from("198.51.100.1")).await.unwrap();
        assert!(outside.is_none(), "ngoài dải: không vào");
        let unknown = support.enter(&agent, &setup.shop, &RequestFacts::new(None)).await.unwrap();
        assert!(unknown.is_none(), "không biết địa chỉ: không vào");
        let inside = support.enter(&agent, &setup.shop, &from("203.0.113.9")).await.unwrap();
        assert!(inside.is_some_and(|entered| entered.allows("auth.end_users.read")));
    })
    .await
    .unwrap();
}

/// Đặt `auth.require_mfa` = `value` ở khách `slug` bằng `token` (quản trị viên của khách đó, vừa đăng nhập).
pub(crate) async fn set_require_mfa(app: &TestApp, slug: &str, token: &str, value: &str) {
    let answer = app
        .request(autoxide_testkit::http::Method::PUT, "/api/v1/kernel/settings/auth.require_mfa")
        .header("autoxide-tenant", slug)
        .token(token)
        .json(json!({"value": value}))
        .send()
        .await
        .unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.json());
}

/// Bật TOTP cho người cầm `token` (khách `slug`) qua REST: lần dùng sau của token có quyền của role đòi MFA.
pub(crate) async fn turn_on_totp(app: &TestApp, slug: &str, token: &str) {
    let post = async |path: &str, body: Value| {
        let request = app.post(&format!("/api/v1/auth{path}")).header("autoxide-tenant", slug);
        let answer = request.token(token).json(body).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        answer.json()
    };
    let setup = post("/me/mfa/totp", json!({"current_password": PASSWORD})).await;
    let secret = setup["data"]["secret"].as_str().unwrap();
    let now = u64::try_from(autoxide_kernel::time::Timestamp::now().as_unix_seconds()).unwrap();
    post("/me/mfa/totp/confirm", json!({"code": crate::mfa::service::tests::code_at(secret, now)}))
        .await;
}

/// Số event `auth.support_access_started` khách `shop` đã nhận.
async fn support_started(setup: &Setup) -> usize {
    settle(&setup.app).await;
    let sql = "SELECT id FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.support_access_started'";
    let rows: Vec<(uuid::Uuid,)> = setup.shop.db().read().sql(sql).all().await.unwrap();
    rows.len()
}

/// Khách được hỗ trợ bật `auth.require_mfa` (khách nền tảng không bật): nhân sự nền tảng chưa có MFA không dùng được
/// lần cấp hỗ trợ ở đó, và lần thử bị từ chối không làm khách nhận tin "hỗ trợ đã bắt đầu"; bật MFA xong thì vào được.
#[tokio::test]
async fn khach_bat_mfa_cho_moi_nhan_su_ap_ca_nguoi_vao_ho_tro() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup(test).await;
        let body = grant_body(&setup, "support", 2);
        let (status, granted) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");

        // Quản trị viên của khách có MFA trước, không thì lệnh bật bị từ chối (`auth.admin_needs_second_factor`).
        turn_on_totp(&setup.app, "shop", &setup.shop_admin).await;
        set_require_mfa(&setup.app, "shop", &setup.shop_admin, "true").await;
        let (status, refused) =
            call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(support_started(&setup).await, 0, "a refused try is not a start");

        // Đối chứng: chính người đó bật MFA thì vào được — lần từ chối trên là do MFA.
        turn_on_totp(&setup.app, "default", &setup.agent).await;
        let (status, listed) =
            call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(support_started(&setup).await, 1);
    })
    .await
    .unwrap();
}

/// Lệnh cấm nhân sự giữ ở khách nền tảng đi theo khi vào khách bằng lần cấp hỗ trợ
/// (`home_bans`).
#[tokio::test]
async fn cam_o_khach_nen_tang_ap_ca_khi_vao_ho_tro() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup(test).await;
        let grant = grant_body(&setup, "support", 2);
        let mode = Some(json!({"mode": "standing"}));
        let (status, body) =
            call(&setup, "PUT", "/support-access/mode", &setup.shop_admin, None, mode).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(grant)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, _) = call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::OK);
        let ban = RoleInput {
            denies: vec!["auth.end_users.read".to_owned()],
            requires_mfa: false,
            name: "no_customer_reads".to_owned(),
            description: String::new(),
            permissions: Vec::new(),
            grants: Vec::new(),
        };
        let platform = &services.tenant;
        let ban = services.roles.create(platform, Actor::system(), ban).await.unwrap().id;
        let system = Actor::system();
        services.roles.set_user_roles(platform, system, setup.agent_id, vec![ban]).await.unwrap();
        let (status, body) =
            call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    })
    .await
    .unwrap();
}
