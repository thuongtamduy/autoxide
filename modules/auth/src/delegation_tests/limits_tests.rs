//! Giới hạn của người vào bằng uỷ quyền: role vừa đòi MFA có hiệu lực ngay, tra uỷ quyền theo role đi theo index,
//! không tạo được nhà cung cấp đăng nhập, uỷ quyền role admin đòi người cấp toàn quyền. Cả SQLite và Postgres.

use super::*;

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

/// Người vào khách con bằng uỷ quyền không thêm được nhà cung cấp đăng nhập ở đó (nó sống bằng quyền của một tài khoản của
/// chính khách): 403 `auth.home_account_required`, không phải "phiên đã kết thúc".
#[tokio::test]
async fn vao_bang_uy_quyen_khong_them_duoc_nha_cung_cap_dang_nhap() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let role = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "sso-operator".to_owned(),
            description: String::new(),
            permissions: vec![
                "auth.oidc.read".to_owned(),
                "auth.oidc.manage".to_owned(),
                "auth.invitations.manage".to_owned(),
            ],
            grants: Vec::new(),
        };
        let role = services.roles.create(&chain.parent, Actor::system(), role).await.unwrap();
        let operator = person(&services, &chain.parent, "ops@parent.example").await;
        services.roles.set_user_roles(&chain.parent, Actor::system(), operator, vec![role.id]).await.unwrap();
        let body = json!({"child_tenant_id": chain.child.id().as_uuid(), "role_id": role.id, "reason": "Run the shop's sign-in"});
        let (status, granted) = call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let ops = sign_in(&chain.app, "parent", "ops@parent.example").await;
        let (status, listed) = call(&chain, "GET", "/oidc-providers", &ops, Some("child"), None).await;
        assert_eq!(status, StatusCode::OK, "uỷ quyền có hiệu lực: {listed}");
        let body = json!({"slug": "corp", "kind": "oidc", "name": "Corp", "client_id": "x",
                          "issuer": "https://idp.example.com", "redirect_uris": ["https://app.example.com/cb"]});
        let (status, refused) = call(&chain, "POST", "/oidc-providers", &ops, Some("child"), Some(body)).await;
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
