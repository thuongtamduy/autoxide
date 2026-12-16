//! Uỷ quyền theo cây khách hàng, qua REST với module `auth` thật trên
//! hai khách cha – con (cả SQLite và Postgres).

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::role::RoleInput;
use crate::user::NewUser;

const PASSWORD: &str = "correct horse battery staple";

pub(crate) struct Chain {
    pub(crate) app: TestApp,
    pub(crate) parent: TenantContext,
    pub(crate) child: TenantContext,
    /// Token của quản trị viên khách cha và của người giữ role `support`.
    pub(crate) admin: String,
    pub(crate) agent: String,
    pub(crate) role_id: String,
}

pub(crate) async fn person(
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

pub(crate) async fn sign_in(app: &TestApp, slug: &str, email: &str) -> String {
    let body = json!({"email": email, "password": PASSWORD});
    let response = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", slug)
        .json(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
    response.json()["data"]["access_token"].as_str().unwrap().to_owned()
}

pub(crate) async fn chain(test: &TestDatabase) -> (Chain, crate::testing::Services) {
    let services = crate::testing::services(test).await;
    let mailer: Arc<dyn Mailer> = services.mails.clone();
    let app = TestApp::builder(test)
        .tenant("parent")
        // `child` là con của `parent` (sổ khách của kernel ở database điều khiển, cả `parent_id` lẫn đường dẫn cây).
        .child_tenant("child", "parent", false)
        .tenant("stranger")
        .provide::<dyn Mailer>(mailer)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let parent = app.tenant("parent").await.unwrap();
    let child = app.tenant("child").await.unwrap();
    let admin_id = person(&services, &parent, "boss@parent.example").await;
    let write = parent.db().begin_write().await.unwrap();
    crate::role::grant_admin(&write, &parent, admin_id).await.unwrap();
    write.commit().await.unwrap();
    crate::testing::admin_without_mfa(&parent).await;
    let agent_id = person(&services, &parent, "agent@parent.example").await;
    let role = RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: "support".to_owned(),
        description: String::new(),
        permissions: vec!["auth.end_users.read".to_owned(), "auth.end_users.manage".to_owned()],
        grants: Vec::new(),
    };
    let role = services.roles.create(&parent, Actor::system(), role).await.unwrap();
    services.roles.set_user_roles(&parent, Actor::system(), agent_id, vec![role.id]).await.unwrap();
    let admin = sign_in(&app, "parent", "boss@parent.example").await;
    let agent = sign_in(&app, "parent", "agent@parent.example").await;
    let chain = Chain { app, parent, child, admin, agent, role_id: role.id.to_string() };
    (chain, services)
}

pub(crate) async fn call(
    chain: &Chain,
    method: &str,
    path: &str,
    token: &str,
    tenant: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request = chain.app.request(method, &format!("/api/v1/auth{path}")).token(token);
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

#[tokio::test]
async fn uy_quyen_cha_vao_con_va_audit_hai_phia() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let buyer = NewUser { email: "buyer@example.com".to_owned(), name: "Buyer".to_owned(), password: None };
        let buyer = services.users.create_end_user(&chain.child, Actor::system(), buyer).await.unwrap();

        // Chưa uỷ quyền: vào khách con là sai khách.
        let (status, refused) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");

        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Run the shop's customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let delegation = granted["data"]["id"].as_str().unwrap().to_owned();

        let (status, listed) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed["data"][0]["id"], buyer.id.to_string());
        // Chỉ quyền của role: không xem được nhân sự của khách con.
        let (status, _) = call(&chain, "GET", "/users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (_, tenants) = call(&chain, "GET", "/me/tenants", &chain.agent, None, None).await;
        let access: Vec<(&str, &str)> = tenants["data"].as_array().unwrap().iter().map(|t| (t["slug"].as_str().unwrap(), t["access"].as_str().unwrap())).collect();
        assert_eq!(access, [("parent", "direct"), ("child", "delegation")]);
        // Ở khách con: `GET /me` biết người dùng được làm gì ở đây và vào bằng uỷ quyền.
        let (status, me) = call(&chain, "GET", "/me", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!((me["data"]["access"].as_str(), me["data"]["home_tenant_id"].clone()), (Some("delegation"), json!(chain.parent.id().as_uuid())));
        assert_eq!(me["data"]["tenant_id"], json!(chain.child.id().as_uuid()));
        assert!(me["data"]["permissions"].as_array().unwrap().iter().any(|p| p == "auth.end_users.read"), "{me}");

        // Thay đổi ở khách con mang đường vào (audit của con thấy); việc cấp ghi ở khách cha.
        let path = format!("/end-users/{}", buyer.id);
        let (status, _) = call(&chain, "PATCH", &path, &chain.agent, Some("child"), Some(json!({"disabled": true}))).await;
        assert_eq!(status, StatusCode::OK);
        let rows: Vec<(Option<String>, Option<uuid::Uuid>)> = chain.child.db().read()
            .sql("SELECT actor_access, actor_access_id FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.user_updated'")
            .all().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0.as_deref(), Some("delegation"));
        assert_eq!(rows[0].1.map(|id| id.to_string()), Some(delegation.clone()));
        let granted_rows: Vec<(uuid::Uuid,)> = chain.parent.db().read()
            .sql("SELECT id FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.delegation_granted'")
            .all().await.unwrap();
        assert_eq!(granted_rows.len(), 1);

        // Khách con thấy uỷ quyền nhận được.
        let child_admin = person(&services, &chain.child, "boss@child.example").await;
        let write = chain.child.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &chain.child, child_admin).await.unwrap();
        write.commit().await.unwrap();
        crate::testing::admin_without_mfa(&chain.child).await;
        let child_boss = sign_in(&chain.app, "child", "boss@child.example").await;
        let (_, incoming) = call(&chain, "GET", "/delegations?direction=incoming", &child_boss, None, None).await;
        assert_eq!(incoming["data"][0]["id"], delegation.as_str(), "{incoming}");

        // Thu hồi: request kế bị từ chối.
        let (status, _) = call(&chain, "DELETE", &format!("/delegations/{delegation}"), &chain.admin, None, None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn uy_quyen_khong_cho_khach_khong_phai_con() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let stranger = chain.app.tenant("stranger").await.unwrap();
        let body = json!({"child_tenant_id": stranger.id().as_uuid(), "role_id": chain.role_id, "reason": "No"});
        let (status, refused) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["errors"][0]["code"], "auth.delegation_not_descendant");
        // Người không có `auth.delegations.manage` không cấp được.
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Me"});
        let (status, _) = call(&chain, "POST", "/delegations", &chain.agent, None, Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Khách cha xem danh sách khách con để chọn khi uỷ quyền: thấy khách con, không thấy khách lạ;
/// người không có `auth.delegations.manage` bị chặn.
#[tokio::test]
async fn khach_cha_xem_danh_sach_khach_con() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let (status, listed) =
            call(&chain, "GET", "/delegations/tenants", &chain.admin, None, None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let rows = listed["data"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{listed}");
        assert_eq!(rows[0]["id"], chain.child.id().as_uuid().to_string());
        assert_eq!(rows[0]["parent_id"], chain.parent.id().as_uuid().to_string());
        assert_eq!(rows[0]["slug"], "child");
        let (status, _) =
            call(&chain, "GET", "/delegations/tenants", &chain.agent, None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Rà soát bảo mật 2026-11: role đòi MFA không cấp quyền ở khách con cho người chưa bật MFA, như ở
/// khách nhà — uỷ quyền không phải đường vòng qua yêu cầu MFA.
#[tokio::test]
async fn uy_quyen_role_doi_mfa_can_mfa() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let (status, _) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK);

        let write = chain.parent.db().begin_write().await.unwrap();
        write
            .sql("UPDATE auth_role SET requires_mfa = :yes WHERE tenant_id = :tenant AND id = :id")
            .bind("yes", true)
            .bind("id", uuid::Uuid::parse_str(&chain.role_id).unwrap())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        // Ở khách nhà role không còn hiệu lực; ở khách con cũng vậy.
        let (status, _) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Điều kiện trên membership ở khách nhà cũng chặn đường vào khách con bằng uỷ quyền: ra ngoài dải IP
/// thì không vào được, không thì uỷ quyền là đường vòng qua điều kiện.
#[tokio::test]
async fn dieu_kien_membership_chan_ca_uy_quyen() {
    TestDatabase::run(async |test| {
        let (chain, _services) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Run the shop's customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let (status, _) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK);
        // Role `support` ở nút gốc của khách cha chỉ có hiệu lực từ dải văn phòng; request trong test không có địa
        // chỉ client nên không thoả.
        let conditions = crate::role::conditions::Conditions {
            allowed_ips: vec!["203.0.113.0/24".to_owned()],
            hours: None,
        };
        let write = chain.parent.db().begin_write().await.unwrap();
        write
            .update::<crate::role::entity::UserRoleRow>()
            .set(crate::role::entity::UserRoleRow::CONDITIONS, conditions.stored())
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let (status, refused) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    })
    .await
    .unwrap();
}

/// Người có membership giới hạn không uỷ quyền role chính mình giữ xuống khách con (mở quyền ở khách khác
/// còn mãi sau lần kích hoạt có hạn); role mình không giữ thì vẫn uỷ quyền được.
#[tokio::test]
async fn nguoi_co_gioi_han_khong_uy_quyen_role_minh_giu() {
    TestDatabase::run(async |test| {
        let (chain, _services) = chain(test).await;
        let conditions = crate::role::conditions::Conditions {
            allowed_ips: Vec::new(),
            hours: Some(crate::role::conditions::WorkingHours {
                days: vec![1, 2, 3, 4, 5, 6, 7],
                from: "00:00".to_owned(),
                to: "24:00".to_owned(),
                time_zone: "UTC".to_owned(),
            }),
        };
        let write = chain.parent.db().begin_write().await.unwrap();
        write
            .update::<crate::role::entity::UserRoleRow>()
            .set(crate::role::entity::UserRoleRow::CONDITIONS, conditions.stored())
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let (_, roles) = call(&chain, "GET", "/roles", &chain.admin, None, None).await;
        let admin_role = roles["data"].as_array().unwrap().iter().find(|role| role["name"] == "admin").unwrap()["id"].clone();
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": admin_role, "reason": "Run the child"});
        let (status, refused) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::FORBIDDEN, Some("auth.own_conditions")), "{refused}");
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Run the shop's customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
    })
    .await
    .unwrap();
}

/// Role cấm người dùng giữ ở khách nhà (ngoài role được uỷ quyền) cũng áp khi họ vào khách con: cấm thắng mọi role
/// cấp, ở mọi đường vào — không thì uỷ quyền là đường vòng qua lệnh cấm.
#[tokio::test]
async fn cam_o_khach_nha_ap_ca_khi_vao_khach_con() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let ban = RoleInput {
            denies: vec!["auth.end_users.read".to_owned()],
            requires_mfa: false,
            name: "no_customer_reads".to_owned(),
            description: String::new(),
            permissions: Vec::new(),
            grants: Vec::new(),
        };
        let ban = services.roles.create(&chain.parent, Actor::system(), ban).await.unwrap();
        let agent = services.users.find_by_email(&chain.parent, "agent@parent.example").await.unwrap().unwrap();
        let support = uuid::Uuid::parse_str(&chain.role_id).unwrap();
        services.roles.set_user_roles(&chain.parent, Actor::system(), agent.id, vec![support, ban.id]).await.unwrap();
        let (status, _) = call(&chain, "GET", "/end-users", &chain.agent, None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "cấm ở khách nhà");

        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let (status, refused) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    })
    .await
    .unwrap();
}

/// Uỷ quyền là trao quyền ở khách con cho những người giữ role: người cấp phải có mọi quyền của role, ít nhất rộng bằng
/// (như khi gán role) — người chỉ có `auth.delegations.manage` không mở được quyền mình không có.
#[tokio::test]
async fn nguoi_cap_uy_quyen_phai_bao_role() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let delegator = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "delegator".to_owned(),
            description: String::new(),
            permissions: vec!["auth.delegations.manage".to_owned()],
            grants: Vec::new(),
        };
        let delegator = services.roles.create(&chain.parent, Actor::system(), delegator).await.unwrap();
        let clerk = person(&services, &chain.parent, "clerk@parent.example").await;
        services.roles.set_user_roles(&chain.parent, Actor::system(), clerk, vec![delegator.id]).await.unwrap();
        let clerk = sign_in(&chain.app, "parent", "clerk@parent.example").await;

        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Customer care"});
        let (status, refused) = call(&chain, "POST", "/delegations", &clerk, None, Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "auth.role_beyond_you", "{refused}");
    })
    .await
    .unwrap();
}

/// Hai lần thu hồi cùng một uỷ quyền cùng lúc: cả hai trả 200, đúng một lần ghi (một event `delegation_revoked`,
/// người thu hồi không bị lần sau ghi đè). Cả SQLite và Postgres.
#[tokio::test]
async fn thu_hoi_dong_thoi_ghi_mot_lan() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let path = format!("/delegations/{}", granted["data"]["id"].as_str().unwrap());
        let (first, second) = tokio::join!(
            call(&chain, "DELETE", &path, &chain.admin, None, None),
            call(&chain, "DELETE", &path, &chain.admin, None, None),
        );
        assert_eq!((first.0, second.0), (StatusCode::OK, StatusCode::OK), "{first:?} {second:?}");
        assert_eq!(first.1["data"]["revoked_at"], second.1["data"]["revoked_at"]);
        let revoked: Vec<(uuid::Uuid,)> = chain.parent.db().read_latest()
            .sql("SELECT id FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.delegation_revoked'")
            .all().await.unwrap();
        assert_eq!(revoked.len(), 1);
    })
    .await
    .unwrap();
}

/// Uỷ quyền kiểm role theo bản đang có lúc ghi (khoá dòng role, đọc trong transaction), không theo bản đọc có thể trễ:
/// role vừa bị xoá mà bản đọc còn thấy thì 422, không tạo uỷ quyền trỏ tới role không còn. Cả SQLite và Postgres.
#[tokio::test]
async fn uy_quyen_kiem_role_luc_ghi() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let role = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "temporary".to_owned(),
            description: String::new(),
            permissions: vec!["auth.end_users.read".to_owned()],
            grants: Vec::new(),
        };
        let role = services.roles.create(&chain.parent, Actor::system(), role).await.unwrap();
        test.freeze_reads(chain.app.database()).await.unwrap();
        services.roles.delete(&chain.parent, Actor::system(), role.id).await.unwrap();

        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": role.id, "reason": "Care"});
        let (status, refused) =
            call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        let rows: Vec<(uuid::Uuid,)> = chain
            .parent
            .db()
            .read_latest()
            .sql("SELECT id FROM auth_delegation WHERE tenant_id = :tenant")
            .all()
            .await
            .unwrap();
        assert!(rows.is_empty());
    })
    .await
    .unwrap();
}

/// Tool MCP của uỷ quyền: xem uỷ quyền đã cấp / đã nhận và thu hồi (cấp uỷ quyền chỉ qua REST).
#[tokio::test]
async fn tool_mcp_uy_quyen() {
    use autoxide_testkit::tool;
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Run the shop's customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let delegation = granted["data"]["id"].as_str().unwrap().to_owned();
        let ok = |answer: autoxide_testkit::mcp::CallToolResult| {
            assert_ne!(answer.is_error, Some(true), "{answer:?}");
            answer.structured_content.unwrap()
        };

        let boss = chain.app.mcp(&chain.admin).await.unwrap();
        let out = ok(boss.call_tool(tool("auth.list_delegations", json!({}))).await.unwrap());
        assert_eq!(out["data"][0]["id"], delegation.as_str(), "{out}");
        assert!(out["pagination"].is_object(), "{out}");

        // Khách con thấy uỷ quyền nhận được và thu hồi được nó.
        let child_admin = person(&services, &chain.child, "boss@child.example").await;
        let write = chain.child.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &chain.child, child_admin).await.unwrap();
        write.commit().await.unwrap();
        crate::testing::admin_without_mfa(&chain.child).await;
        let child_boss = sign_in(&chain.app, "child", "boss@child.example").await;
        let kid = chain.app.mcp(&child_boss).await.unwrap();
        let incoming = ok(kid.call_tool(tool("auth.list_delegations", json!({"direction": "incoming"}))).await.unwrap());
        assert_eq!(incoming["data"][0]["id"], delegation.as_str(), "{incoming}");
        let revoked = ok(kid.call_tool(tool("auth.revoke_delegation", json!({"id": delegation}))).await.unwrap());
        assert!(revoked["data"]["revoked_at"].is_string(), "{revoked}");
        // Khách cha thu hồi lại: đã thu hồi, giữ nguyên.
        let again = ok(boss.call_tool(tool("auth.revoke_delegation", json!({"id": delegation}))).await.unwrap());
        assert_eq!(again["data"]["revoked_at"], revoked["data"]["revoked_at"], "{again}");
        let (status, _) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_nen_tang_khong_dung_duong_uy_quyen() {
    use autoxide_kernel::db::TenantKey;
    use autoxide_kernel::tenancy::root_of;
    use autoxide_kernel::time::Timestamp;

    TestDatabase::run(async |test| {
        let (setup, services) = crate::support_tests::setup_in(test).await;
        let platform = services.tenant.clone();
        assert!(platform.is_platform());
        // `shop` là con của khách nền tảng.
        let control = autoxide_testkit::all_tenants(setup.app.database()).begin_write().await.unwrap();
        control
            .sql("UPDATE kernel_tenants SET parent_id = :parent, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :parent_path) || :own WHERE id = :child")
            .bind("parent", platform.id().as_uuid())
            .bind("parent_path", platform.id().as_uuid())
            .bind("own", setup.shop.id().as_uuid().simple().to_string())
            .bind("child", setup.shop.id().as_uuid())
            .execute()
            .await
            .unwrap();
        control.commit().await.unwrap();
        services
            .roles
            .set_user_roles(&platform, Actor::system(), setup.agent_id, vec![setup.role_id])
            .await
            .unwrap();
        crate::support_tests::set_mode(&setup, "disabled").await;

        let body = json!({"child_tenant_id": setup.shop.id().as_uuid(), "role_id": setup.role_id, "reason": "Help the shop"});
        let (status, refused) =
            crate::support_tests::call(&setup, "POST", "/delegations", &setup.platform_admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["errors"][0]["code"], "auth.delegation_from_platform", "{refused}");

        // Dòng uỷ quyền có sẵn từ trước (ghi thẳng): không mở gì.
        let row = crate::delegation::DelegationRow {
            tenant_id: TenantKey::new(platform.id()),
            id: uuid::Uuid::now_v7(),
            child_tenant_id: setup.shop.id().as_uuid(),
            role_id: setup.role_id,
            org_id: root_of(setup.shop.id()).as_uuid(),
            reason: "old".to_owned(),
            granted_by: None,
            expires_at: None,
            revoked_at: None,
            revoked_by: None,
            created_at: Timestamp::now(),
        };
        let write = platform.db().begin_write().await.unwrap();
        write.insert(row).exec().await.unwrap();
        write.commit().await.unwrap();
        let (status, refused) =
            crate::support_tests::call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        // Danh sách khách vào được cũng không nêu dòng đó.
        let (status, tenants) =
            crate::support_tests::call(&setup, "GET", "/me/tenants", &setup.agent, None, None).await;
        assert_eq!(status, StatusCode::OK, "{tenants}");
        let access: Vec<&str> =
            tenants["data"].as_array().unwrap().iter().map(|t| t["access"].as_str().unwrap()).collect();
        assert_eq!(access, ["direct"], "{tenants}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_con_thu_hoi_uy_quyen_den() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Run the shop's customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let delegation = granted["data"]["id"].as_str().unwrap().to_owned();
        let (status, listed) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");

        let owner = person(&services, &chain.child, "owner@child.example").await;
        let write = chain.child.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &chain.child, owner).await.unwrap();
        write.commit().await.unwrap();
        crate::testing::admin_without_mfa(&chain.child).await;
        let owner = sign_in(&chain.app, "child", "owner@child.example").await;
        // Khách không nhận uỷ quyền này: như không có.
        let stranger_id = person(&services, &chain.app.tenant("stranger").await.unwrap(), "x@stranger.example").await;
        let stranger_tenant = chain.app.tenant("stranger").await.unwrap();
        let write = stranger_tenant.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &stranger_tenant, stranger_id).await.unwrap();
        write.commit().await.unwrap();
        crate::testing::admin_without_mfa(&stranger_tenant).await;
        let stranger = sign_in(&chain.app, "stranger", "x@stranger.example").await;
        let path = format!("/delegations/{delegation}");
        let (status, refused) = call(&chain, "DELETE", &path, &stranger, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");

        let (status, revoked) = call(&chain, "DELETE", &path, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
        assert!(revoked["data"]["revoked_at"].is_string(), "{revoked}");
        let (status, refused) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        let (status, again) = call(&chain, "DELETE", &path, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK, "gọi lại an toàn: {again}");
        // Audit hai phía: khách cha giữ dòng, khách con thu hồi; mỗi bên đúng một event.
        for tenant in [&chain.parent, &chain.child] {
            let rows: Vec<(uuid::Uuid,)> = tenant.db().read()
                .sql("SELECT id FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.delegation_revoked'")
                .all().await.unwrap();
            assert_eq!(rows.len(), 1, "{}", tenant.slug());
        }
    })
    .await
    .unwrap();
}

/// Khách giữa chuỗi cha → con → cháu không thu hồi được uỷ quyền cha cấp thẳng cho cháu; cháu thì được.
#[tokio::test]
async fn khach_giua_khong_thu_hoi_uy_quyen_cap_cho_chau() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let grandchild = chain.app.tenant("stranger").await.unwrap();
        let control = autoxide_testkit::all_tenants(chain.app.database()).begin_write().await.unwrap();
        control
            .sql("UPDATE kernel_tenants SET parent_id = :parent, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :parent_path) || :own WHERE id = :child")
            .bind("parent", chain.child.id().as_uuid())
            .bind("parent_path", chain.child.id().as_uuid())
            .bind("own", grandchild.id().as_uuid().simple().to_string())
            .bind("child", grandchild.id().as_uuid())
            .execute()
            .await
            .unwrap();
        control.commit().await.unwrap();
        let body = json!({"child_tenant_id": grandchild.id().as_uuid(), "role_id": chain.role_id, "reason": "Run the shop's customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let path = format!("/delegations/{}", granted["data"]["id"].as_str().unwrap());

        let mut tokens = Vec::new();
        for (tenant, email) in [(&chain.child, "owner@child.example"), (&grandchild, "owner@stranger.example")] {
            let owner = person(&services, tenant, email).await;
            let write = tenant.db().begin_write().await.unwrap();
            crate::role::grant_admin(&write, tenant, owner).await.unwrap();
            write.commit().await.unwrap();
            crate::testing::admin_without_mfa(tenant).await;
            tokens.push(sign_in(&chain.app, tenant.slug(), email).await);
        }
        let (status, refused) = call(&chain, "DELETE", &path, &tokens[0], None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
        let (status, revoked) = call(&chain, "DELETE", &path, &tokens[1], None, None).await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
    })
    .await
    .unwrap();
}

/// Role vừa bật `requires_mfa` có hiệu lực ngay khi vào khách con, kể cả khi bản đọc còn trễ.
#[tokio::test]
async fn role_vua_doi_mfa_co_hieu_luc_ngay_khi_vao_khach_con() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": chain.role_id, "reason": "Care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let (status, _) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK);

        test.freeze_reads(chain.app.database()).await.unwrap();
        let write = chain.parent.db().begin_write().await.unwrap();
        write
            .sql("UPDATE auth_role SET requires_mfa = :yes WHERE tenant_id = :tenant AND id = :id")
            .bind("yes", true)
            .bind("id", uuid::Uuid::parse_str(&chain.role_id).unwrap())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let (status, refused) = call(&chain, "GET", "/end-users", &chain.agent, Some("child"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    })
    .await
    .unwrap();
}

/// Uỷ quyền còn hiệu lực cho các role người dùng giữ ở nút gốc (`DelegationService::usable`, chạy khi vào khách con
/// và ở `GET /me/tenants`): đọc qua `auth_delegation_role_live_idx` (`m0006`), không quét bảng. Không có `LIMIT` (mọi
/// uỷ quyền chưa thu hồi của vài role): sắp theo `id` trên tập nhỏ đó là chấp nhận được.
#[tokio::test]
async fn tra_uy_quyen_theo_role_di_theo_index() {
    TestDatabase::run(async |test| {
        use crate::list_plan_tests::{Values, plan, seed};
        let (chain, _) = chain(test).await;
        let role: uuid::Uuid = chain.role_id.parse().unwrap();
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": role, "reason": "Run the shop's customer care"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let database = autoxide_testkit::all_tenants(chain.app.database());
        let values = Values { tenant: chain.parent.id().as_uuid(), role, orgs: Vec::new() };
        if test.backend() == autoxide_kernel::config::DatabaseBackend::Postgres {
            seed(&database, &values).await;
        }
        let request = chain.app.request(autoxide_testkit::http::Method::GET, "/api/v1/auth/me/tenants").token(&chain.agent);
        let (response, statements) = chain.app.statements(request.send()).await;
        let response = response.unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        assert_eq!(response.json()["data"].as_array().unwrap().len(), 2, "{}", response.json());
        let lookup = statements
            .iter()
            .find(|sql| sql.contains("FROM \"auth_delegation\"") && sql.contains("\"role_id\" IN"))
            .unwrap_or_else(|| panic!("{statements:#?}"));
        let plan = plan(&database, test.backend(), &values, lookup).await;
        let message = format!("{:?}: {lookup}\n{plan:#?}", test.backend());
        assert!(
            plan.iter().all(|line| !line.contains("Seq Scan") && line.trim() != "SCAN auth_delegation"),
            "{message}"
        );
        assert!(plan.iter().any(|line| line.contains("auth_delegation_role_live_idx")), "{message}");
    })
    .await
    .unwrap();
}

/// Người vào khách con bằng uỷ quyền không tạo được token SCIM ở đó (token sống bằng quyền của một tài khoản của chính
/// khách): 403 `auth.home_account_required`, không phải "phiên đã kết thúc".
#[tokio::test]
async fn vao_bang_uy_quyen_khong_tao_duoc_token_scim() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let role = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "scim-operator".to_owned(),
            description: String::new(),
            permissions: vec![
                "auth.scim.read".to_owned(),
                "auth.scim.manage".to_owned(),
                "auth.invitations.manage".to_owned(),
            ],
            grants: Vec::new(),
        };
        let role = services.roles.create(&chain.parent, Actor::system(), role).await.unwrap();
        let operator = person(&services, &chain.parent, "ops@parent.example").await;
        services.roles.set_user_roles(&chain.parent, Actor::system(), operator, vec![role.id]).await.unwrap();
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": role.id, "reason": "Run the shop's sync"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let ops = sign_in(&chain.app, "parent", "ops@parent.example").await;
        let (status, listed) = call(&chain, "GET", "/scim/tokens", &ops, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK, "uỷ quyền có hiệu lực: {listed}");
        let body = json!({"name": "Entra ID"});
        let (status, refused) = call(&chain, "POST", "/scim/tokens", &ops, Some("child"), Some(body)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.home_account_required")),
            "{refused}"
        );
        // Lời mời cũng vậy: lúc nhận, quyền người mời được đọc lại ở khách con — nơi họ không có tài khoản.
        let body = json!({"email": "new@child.example", "role_ids": []});
        let (status, refused) = call(&chain, "POST", "/invitations", &ops, Some("child"), Some(body)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.home_account_required")),
            "{refused}"
        );
    })
    .await
    .unwrap();
}

/// Uỷ quyền role `admin` phủ cả permission thêm sau: người giữ role có từng permission của danh mục hôm nay (không phải
/// `admin`) không uỷ quyền được nó; quản trị viên thì được.
#[tokio::test]
async fn uy_quyen_admin_doi_nguoi_cap_toan_quyen() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let every: Vec<String> =
            services.roles.catalog().iter().map(|permission| permission.name().to_owned()).collect();
        let role = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "everything".to_owned(),
            description: String::new(),
            permissions: every,
            grants: Vec::new(),
        };
        let role = services.roles.create(&chain.parent, Actor::system(), role).await.unwrap();
        let holder = person(&services, &chain.parent, "all@parent.example").await;
        services.roles.set_user_roles(&chain.parent, Actor::system(), holder, vec![role.id]).await.unwrap();
        let all = sign_in(&chain.app, "parent", "all@parent.example").await;
        let admin_role = crate::role::role_by_name(&chain.parent, "admin").await.unwrap().unwrap();
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": admin_role, "reason": "Run the shop"});
        let (status, refused) = call(&chain, "POST", "/delegations", &all, None, Some(body.clone())).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.role_beyond_you")),
            "{refused}"
        );
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
    })
    .await
    .unwrap();
}

/// Danh sách khách bên dưới đi theo trang keyset: cháu nằm ngay sau cha, `depth` đúng tầng, đi hết các trang không
/// trùng không sót; khách ngoài cây không lộ.
#[tokio::test]
async fn khach_cha_xem_khach_con_chau_theo_trang() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("top")
            .child_tenant("left", "top", false)
            .child_tenant("right", "top", false)
            .child_tenant("leaf", "left", false)
            .tenant("outside")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let top = app.tenant("top").await.unwrap();
        let left = app.tenant("left").await.unwrap();
        let directory = app.tenant_directory(&crate::testing::manifest());
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let query = autoxide_kernel::pagination::NaturalOrderPageQuery::new(
                Some("1".into()),
                cursor,
                None,
            );
            let page = autoxide_kernel::pagination::PageRequest::try_from(query).unwrap();
            let found = directory.tenant_descendants_page(top.id(), &page).await.unwrap();
            assert!(found.data.len() <= 1);
            seen.extend(
                found.data.into_iter().map(|child| (child.slug, child.depth, child.parent_id)),
            );
            cursor = found.pagination.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        // Thứ tự cây: mỗi khách ngay sau cha, anh em theo id (left tạo trước right nên id nhỏ hơn).
        assert_eq!(
            seen,
            [
                ("left".to_owned(), 1, top.id()),
                ("leaf".to_owned(), 2, left.id()),
                ("right".to_owned(), 1, top.id()),
            ]
        );
    })
    .await
    .unwrap();
}
