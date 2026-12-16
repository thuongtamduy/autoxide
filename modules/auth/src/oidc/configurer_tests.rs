//! Vai "người cấu hình" của nhà cung cấp đăng nhập ngoài (quyết định có tự gộp vào tài khoản có sẵn
//! không) không sống lâu hơn quyền của người đó: mất `auth.oidc.manage`
//! hay bị khoá hết cửa vào thì nhà cung cấp ngừng tự gộp. Cả SQLite và Postgres.

use autoxide_kernel::access::Scope;
use autoxide_kernel::event::Actor;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;

use super::tests::{app, claims, fake_server, oidc_body, provider, sign_in, token};
use crate::http::test_support::PASSWORD;
use crate::user::NewUser;

#[tokio::test]
async fn nguoi_cau_hinh_bi_khoa_het_cua_vao_thi_nha_cung_cap_khong_tu_gop() {
    // Tài khoản cắm sẵn P tạm có `auth.oidc.manage`, dựng nhà cung cấp với issuer kẻ tấn công
    // kiểm soát; sau đó P bị khoá hết cửa vào (đổi email qua SCIM, "không phải tôi"…) rồi được trao
    // toàn quyền. Issuer đó khai email đã xác minh của admin: không được gộp vào admin.
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, _) = app(test, true).await;
        let tenant = services.tenant.clone();
        let input = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "sso".to_owned(),
            description: String::new(),
            permissions: vec!["auth.oidc.manage".to_owned()],
            grants: Vec::new(),
        };
        let sso = services.roles.create(&tenant, Actor::system(), input).await.unwrap();
        let planted = NewUser {
            email: "planted@example.com".to_owned(),
            name: "P".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let planted = services.users.create(&tenant, Actor::system(), planted).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), planted.id, vec![sso.id])
            .await
            .unwrap();
        let planted_token = token(&app, "planted@example.com").await;
        provider(&app, &planted_token, oidc_body(&fake, "evil", false)).await;
        let root =
            services.users.find_by_email(&tenant, "root@example.com").await.unwrap().unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        services
            .users
            .apply_verified_email(&transaction, root.id, &root.email, Timestamp::now())
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        // Khoá hết cửa vào của P (như khi SCIM đổi email), rồi P được trao toàn quyền.
        let transaction = tenant.db().begin_write().await.unwrap();
        services
            .users
            .lock_out_in(&tenant, &transaction, Actor::system(), planted.id)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        crate::testing::grant_admin(&tenant, planted.id).await;
        crate::testing::admin_without_mfa(&tenant).await;

        let (status, body) =
            sign_in(&app, &fake, "evil", claims(&fake, "evil", "s-root", "root@example.com", true))
                .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "auth.oidc_link_required", "{body}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_cau_hinh_mat_quyen_quan_ly_oidc_thi_nha_cung_cap_khong_tu_gop() {
    // Người cấu hình còn role `editor` nhưng mất `auth.oidc.manage`: không gộp vào tài khoản `editor`.
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, _) = app(test, true).await;
        let tenant = services.tenant.clone();
        let role = |name: &str, permissions: &[&str]| crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: name.to_owned(),
            description: String::new(),
            permissions: permissions.iter().map(|permission| (*permission).to_owned()).collect(),
            grants: Vec::new(),
        };
        let sso = services
            .roles
            .create(&tenant, Actor::system(), role("sso", &["auth.oidc.manage"]))
            .await
            .unwrap();
        let editor = services
            .roles
            .create(&tenant, Actor::system(), role("editor", &["notes.write"]))
            .await
            .unwrap();
        let manager = NewUser {
            email: "sso@example.com".to_owned(),
            name: "SSO".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let manager = services.users.create(&tenant, Actor::system(), manager).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), manager.id, vec![sso.id, editor.id])
            .await
            .unwrap();
        let manager_token = token(&app, "sso@example.com").await;
        provider(&app, &manager_token, oidc_body(&fake, "idp", false)).await;
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), ada.id, vec![editor.id])
            .await
            .unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        services
            .users
            .apply_verified_email(&transaction, ada.id, &ada.email, Timestamp::now())
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        // Bản đọc trễ (`freeze_reads`) còn thấy người cấu hình giữ `auth.oidc.manage`: quyết định gộp đọc bản mới nhất.
        test.freeze_reads(app.database()).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), manager.id, vec![editor.id])
            .await
            .unwrap();
        let (status, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-ada", "ada@example.com", true))
                .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "auth.oidc_link_required", "{body}");
    })
    .await
    .unwrap();
}

/// Role `admin` của khách (id dạng JSON).
async fn admin_role(app: &autoxide_testkit::TestApp, admin: &str) -> serde_json::Value {
    let roles = app.get("/api/v1/auth/roles").token(admin).send().await.unwrap().json();
    roles["data"].as_array().unwrap().iter().find(|role| role["name"] == "admin").unwrap()["id"]
        .clone()
}

#[tokio::test]
async fn sua_nha_cung_cap_co_role_mac_dinh_phai_trao_duoc_role_do() {
    // Mọi lần sửa nhà cung cấp còn role mặc định, không chỉ khi đổi trường mặc định.
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let tenant = services.tenant.clone();
        let mut body = oidc_body(&fake, "staff", true);
        body["default_role_id"] = admin_role(&app, &admin).await;
        let created = provider(&app, &admin, body).await;
        let input = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "sso".to_owned(),
            description: String::new(),
            permissions: vec!["auth.oidc.manage".to_owned()],
            grants: Vec::new(),
        };
        let sso = services.roles.create(&tenant, Actor::system(), input).await.unwrap();
        let manager = NewUser {
            email: "sso@example.com".to_owned(),
            name: "SSO".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let manager = services.users.create(&tenant, Actor::system(), manager).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), manager.id, vec![sso.id])
            .await
            .unwrap();
        let manager_token = token(&app, "sso@example.com").await;
        let path = format!("/api/v1/auth/oidc-providers/{}", created["id"].as_str().unwrap());
        let response = app
            .patch(&path)
            .token(&manager_token)
            .json(serde_json::json!({"allowed_email_domains": ["example.com"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::FORBIDDEN, "{}", response.json());
        assert_eq!(response.json()["code"], "auth.role_beyond_you", "{}", response.json());
        assert_eq!(
            response.json()["errors"][0]["code"],
            "more_than_you_have",
            "{}",
            response.json()
        );
        let message = response.json()["errors"][0]["detail"].as_str().unwrap().to_owned();
        assert!(message.contains("remove the default role"), "{message}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_dang_ky_voi_role_mac_dinh_kiem_lai_nguoi_cau_hinh() {
    // Người cấu hình (admin thứ hai) bị hạ quyền: tự đăng ký không còn cấp role mặc định — từ chối.
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let tenant = services.tenant.clone();
        let second = NewUser {
            email: "second@example.com".to_owned(),
            name: "Second".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let second =
            services.users.create_with_roles(&tenant, Actor::system(), second, true).await.unwrap();
        crate::testing::admin_without_mfa(&tenant).await;
        let second_token = token(&app, "second@example.com").await;
        let mut body = oidc_body(&fake, "staff", true);
        body["default_role_id"] = admin_role(&app, &admin).await;
        provider(&app, &second_token, body).await;
        let (status, body) =
            sign_in(&app, &fake, "staff", claims(&fake, "staff", "s-1", "new1@example.com", true))
                .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        services.roles.set_user_roles(&tenant, Actor::system(), second.id, vec![]).await.unwrap();
        let (status, body) =
            sign_in(&app, &fake, "staff", claims(&fake, "staff", "s-2", "new2@example.com", true))
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "auth.oidc_default_role_unavailable", "{body}");
        assert!(services.users.find_by_email(&tenant, "new2@example.com").await.unwrap().is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn role_mac_dinh_khong_dua_vao_quyen_tam_cua_nguoi_cau_hinh() {
    // Người cấu hình chỉ có `auth.oidc.manage` qua lần kích hoạt role đủ điều kiện (quyền tạm): nhà cung cấp trao role
    // mặc định mãi về sau, nên không dựa vào quyền tạm đó — tự đăng ký bị từ chối (như luật nhóm SCIM).
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let tenant = services.tenant.clone();
        let role = |name: &str, permissions: &[&str]| crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: name.to_owned(),
            description: String::new(),
            permissions: permissions.iter().map(|name| (*name).to_owned()).collect(),
            grants: Vec::new(),
        };
        let sso = role("sso_admin", &["auth.oidc.manage", "auth.users.read"]);
        let sso = services.roles.create(&tenant, Actor::system(), sso).await.unwrap().id;
        let reader = role("reader", &["auth.users.read"]);
        let reader = services.roles.create(&tenant, Actor::system(), reader).await.unwrap().id;
        let rule = serde_json::json!({"max_minutes": 60, "requires_approval": false});
        let response = app
            .put(&format!("/api/v1/auth/roles/{sso}/activation"))
            .token(&admin)
            .json(rule)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        let temp = NewUser {
            email: "temp@example.com".to_owned(),
            name: "Temp".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let temp = services.users.create(&tenant, Actor::system(), temp).await.unwrap();
        let memberships = serde_json::json!({"memberships": [{
            "org_id": tenant.id().as_uuid(),
            "role_ids": [sso],
            "eligible_role_ids": [sso],
        }]});
        let response = app
            .put(&format!("/api/v1/auth/users/{}/memberships", temp.id))
            .token(&admin)
            .json(memberships)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
        let temp_token = token(&app, "temp@example.com").await;
        let activation = serde_json::json!({
            "role_id": sso,
            "org_id": tenant.id().as_uuid(),
            "reason": "Set up the company sign-in",
            "minutes": 30,
        });
        let response = app
            .post("/api/v1/auth/me/role-activations")
            .token(&temp_token)
            .json(activation)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::CREATED, "{}", response.json());
        assert_eq!(response.json()["data"]["status"], "active", "{}", response.json());
        let mut body = oidc_body(&fake, "staff", true);
        body["default_role_id"] = serde_json::json!(reader);
        provider(&app, &temp_token, body).await;
        let (status, body) =
            sign_in(&app, &fake, "staff", claims(&fake, "staff", "s-1", "new1@example.com", true))
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "auth.oidc_default_role_unavailable", "{body}");
    })
    .await
    .unwrap();
}

/// Gói giả: không còn chỗ nhân sự nào (`auth.members`), mọi thứ khác không giới hạn.
struct NoSeats;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::Entitlements for NoSeats {
    async fn snapshot(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
    ) -> Result<
        std::sync::Arc<autoxide_kernel::unstable::entitlement::TenantEntitlements>,
        autoxide_kernel::error::Error,
    > {
        Ok(std::sync::Arc::new(
            autoxide_kernel::unstable::entitlement::TenantEntitlements::unrestricted()
                .set_limit("auth.members", Some(0))
                .enable_feature("auth.oidc"),
        ))
    }

    async fn reserve(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        limit: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        if limit.key() == "auth.members" {
            return Err(autoxide_kernel::unstable::entitlement::limit_exceeded(
                "auth.members",
                0,
                0,
            ));
        }
        Ok(())
    }

    async fn confirm(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn release(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn record_usage(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }
}

#[tokio::test]
async fn tu_dang_ky_loi_giua_chung_khong_de_lai_tai_khoan() {
    // Gói hết chỗ nhân sự: tự đăng ký với role mặc định bị từ chối và không để lại tài khoản không
    // role, không liên kết. Khách riêng `alpha` (khách mặc định được miễn hạn mức).
    TestDatabase::run(async |test| {
        use super::tests::{approve, callback, start};
        let fake = fake_server().await;
        let services = crate::testing::services(test).await;
        let mailer: std::sync::Arc<dyn autoxide_kernel::unstable::mail::Mailer> =
            services.mails.clone();
        let plan: std::sync::Arc<dyn autoxide_kernel::unstable::entitlement::Entitlements> =
            std::sync::Arc::new(NoSeats);
        let app = autoxide_testkit::TestApp::builder(test)
            .tenant("alpha")
            .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
            .setting("AUTOXIDE_AUTH_OIDC", "true")
            .setting("AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS", "true")
            .provide::<dyn autoxide_kernel::unstable::mail::Mailer>(mailer)
            .provide::<dyn autoxide_kernel::unstable::entitlement::Entitlements>(plan)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("alpha").await.unwrap();
        let boss = NewUser {
            email: "boss@alpha.example".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
        crate::testing::admin_without_mfa(&tenant).await;
        let response = app
            .post("/api/v1/auth/login")
            .header("autoxide-tenant", "alpha")
            .json(serde_json::json!({"email": "boss@alpha.example", "password": PASSWORD}))
            .send()
            .await
            .unwrap();
        let admin = response.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let roles = app
            .get("/api/v1/auth/roles")
            .token(&admin)
            .header("autoxide-tenant", "alpha")
            .send()
            .await
            .unwrap()
            .json();
        let mut body = oidc_body(&fake, "staff", true);
        body["default_role_id"] = roles["data"].as_array().unwrap()[0]["id"].clone();
        let created = app
            .post("/api/v1/auth/oidc-providers")
            .token(&admin)
            .header("autoxide-tenant", "alpha")
            .json(body)
            .send()
            .await
            .unwrap();
        assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.json());

        let query = start(&app, "staff", Some("alpha")).await;
        let code = approve(&fake, &query, claims(&fake, "staff", "s-1", "new@alpha.example", true));
        let (status, body) = callback(&app, "staff", &code, &query).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "limit_exceeded", "{body}");
        assert!(
            services.users.find_by_email(&tenant, "new@alpha.example").await.unwrap().is_none()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_cau_hinh_co_quyen_hep_hon_thi_nha_cung_cap_khong_tu_gop() {
    // Người cấu hình có CÙNG TÊN permission với tài khoản đích nhưng hẹp hơn (`notes.read` chỉ ở một nút, đích có ở
    // cả khách): không "bao trùm" đích, nên nhà cung cấp của họ không tự gộp vào tài khoản đó.
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, _) = app(test, true).await;
        let tenant = services.tenant.clone();
        let role = |name: &str, permissions: &[&str], grants: Vec<(String, Scope)>| {
            crate::role::RoleInput {
                denies: Vec::new(),
                requires_mfa: false,
                name: name.to_owned(),
                description: String::new(),
                permissions: permissions
                    .iter()
                    .map(|permission| (*permission).to_owned())
                    .collect(),
                grants,
            }
        };
        let narrow = vec![("notes.read".to_owned(), Scope::Unit)];
        let sso = services
            .roles
            .create(&tenant, Actor::system(), role("sso", &["auth.oidc.manage"], narrow))
            .await
            .unwrap();
        let editor = services
            .roles
            .create(&tenant, Actor::system(), role("reader", &["notes.read"], Vec::new()))
            .await
            .unwrap();
        let manager = NewUser {
            email: "sso@example.com".to_owned(),
            name: "SSO".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let manager = services.users.create(&tenant, Actor::system(), manager).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), manager.id, vec![sso.id])
            .await
            .unwrap();
        let manager_token = token(&app, "sso@example.com").await;
        provider(&app, &manager_token, oidc_body(&fake, "idp", false)).await;
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), ada.id, vec![editor.id])
            .await
            .unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        services
            .users
            .apply_verified_email(&transaction, ada.id, &ada.email, Timestamp::now())
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let (status, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-ada", "ada@example.com", true))
                .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "auth.oidc_link_required", "{body}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_role_cua_tai_khoan_dich_doc_ban_moi_nhat() {
    // Role tài khoản đích đang giữ vừa được mở rộng (thêm permission người cấu hình không có) sau khi bản đọc trễ
    // (`freeze_reads`) dừng lại: phần so role (`grant_problems`) đọc bản mới nhất, nên nhà cung cấp không tự gộp.
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, _) = app(test, true).await;
        let tenant = services.tenant.clone();
        let role = |name: &str, permissions: &[&str]| crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: name.to_owned(),
            description: String::new(),
            permissions: permissions.iter().map(|permission| (*permission).to_owned()).collect(),
            grants: Vec::new(),
        };
        let sso = services
            .roles
            .create(&tenant, Actor::system(), role("sso", &["auth.oidc.manage", "notes.read"]))
            .await
            .unwrap();
        let reader = services
            .roles
            .create(&tenant, Actor::system(), role("reader", &["notes.read"]))
            .await
            .unwrap();
        let manager = NewUser {
            email: "sso@example.com".to_owned(),
            name: "SSO".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let manager = services.users.create(&tenant, Actor::system(), manager).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), manager.id, vec![sso.id])
            .await
            .unwrap();
        let manager_token = token(&app, "sso@example.com").await;
        provider(&app, &manager_token, oidc_body(&fake, "idp", false)).await;
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), ada.id, vec![reader.id])
            .await
            .unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        services
            .users
            .apply_verified_email(&transaction, ada.id, &ada.email, Timestamp::now())
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        test.freeze_reads(app.database()).await.unwrap();
        services
            .roles
            .update(
                &tenant,
                Actor::system(),
                reader.id,
                role("reader", &["notes.read", "auth.users.read"]),
                None,
            )
            .await
            .unwrap();
        let (status, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-ada", "ada@example.com", true))
                .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "auth.oidc_link_required", "{body}");
    })
    .await
    .unwrap();
}

/// Người cấu hình chỉ có `auth.oidc.manage`, đã dựng nhà cung cấp `idp` (không cho đăng ký); Ada (chưa có role) đã xác
/// minh email. Trả app, service và id của Ada.
async fn idp_with_plain_ada(
    test: &TestDatabase,
    fake: &super::tests::Fake,
) -> (autoxide_testkit::TestApp, crate::testing::Services, uuid::Uuid) {
    let (app, services, _) = app(test, true).await;
    let tenant = services.tenant.clone();
    let sso = crate::role::RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: "sso".to_owned(),
        description: String::new(),
        permissions: vec!["auth.oidc.manage".to_owned()],
        grants: Vec::new(),
    };
    let sso = services.roles.create(&tenant, Actor::system(), sso).await.unwrap();
    let manager = NewUser {
        email: "sso@example.com".to_owned(),
        name: "SSO".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let manager = services.users.create(&tenant, Actor::system(), manager).await.unwrap();
    services
        .roles
        .set_user_roles(&tenant, Actor::system(), manager.id, vec![sso.id])
        .await
        .unwrap();
    let manager_token = token(&app, "sso@example.com").await;
    provider(&app, &manager_token, oidc_body(fake, "idp", false)).await;
    let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
    let transaction = tenant.db().begin_write().await.unwrap();
    services
        .users
        .apply_verified_email(&transaction, ada.id, &ada.email, Timestamp::now())
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    (app, services, ada.id)
}

#[tokio::test]
async fn tai_khoan_dich_vua_duoc_gan_role_doc_ban_moi_nhat() {
    // Ada chưa có role (người cấu hình "bao" được) thì nhận role `editor` ngay sau khi bản đọc trễ dừng lại: quyền của
    // tài khoản đích đọc bản mới nhất, nên nhà cung cấp của người không có `notes.write` không tự gộp.
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, ada) = idp_with_plain_ada(test, &fake).await;
        let tenant = services.tenant.clone();
        let editor = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "editor".to_owned(),
            description: String::new(),
            permissions: vec!["notes.write".to_owned()],
            grants: Vec::new(),
        };
        let editor = services.roles.create(&tenant, Actor::system(), editor).await.unwrap();
        test.freeze_reads(app.database()).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), ada, vec![editor.id])
            .await
            .unwrap();
        let (status, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-ada", "ada@example.com", true))
                .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "auth.oidc_link_required", "{body}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn email_vua_doi_khong_tra_ra_chu_cu_tren_ban_sao() {
    // Ada vừa đổi email sang địa chỉ khác sau khi bản đọc trễ dừng lại: nhà cung cấp khai địa chỉ cũ thì không tìm ra
    // Ada (tra email đọc bản mới nhất) — không liên kết nhầm; nhà cung cấp không cho đăng ký nên bị từ chối.
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, ada) = idp_with_plain_ada(test, &fake).await;
        let tenant = services.tenant.clone();
        test.freeze_reads(app.database()).await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        services
            .users
            .apply_verified_email(&transaction, ada, "ada.new@example.com", Timestamp::now())
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let (status, body) =
            sign_in(&app, &fake, "idp", claims(&fake, "idp", "s-old", "ada@example.com", true))
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "auth.oidc_signup_closed", "{body}");
    })
    .await
    .unwrap();
}
