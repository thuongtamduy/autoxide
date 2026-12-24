//! Ai bảo lãnh nơi phát danh tính của một nhà cung cấp (`configured_by`), và liên kết tự gộp mở được tài khoản nào: chỉ người
//! đã đặt chính nơi phát đó, hay xác nhận rõ ràng nó, là người bảo lãnh; liên kết chủ tự gắn thì luôn mở. Cả SQLite và
//! Postgres.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::time::Duration;

use super::identity_source::{manager, patch, verified};
use super::*;

/// Role chỉ có `permission`; trả ID.
async fn role(services: &Services, name: &str, permission: &str) -> uuid::Uuid {
    let input = crate::role::RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: name.to_owned(),
        description: String::new(),
        permissions: vec![permission.to_owned()],
        grants: Vec::new(),
    };
    services.roles.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

async fn give(services: &Services, user: uuid::Uuid, roles: Vec<uuid::Uuid>) {
    let tenant = &services.tenant;
    services.roles.set_user_roles(tenant, Actor::system(), user, roles).await.unwrap();
}

async fn enter(app: &TestApp, fake: &Fake, subject: &str, email: &str) -> (u16, String) {
    let (status, body) = sign_in(app, fake, "idp", claims(fake, "idp", subject, email, true)).await;
    (status.as_u16(), body["code"].as_str().unwrap_or_default().to_owned())
}

fn refused() -> (u16, String) {
    (409, "auth.oidc_link_required".to_owned())
}

const OK: (u16, String) = (200, String::new());

/// `PATCH` kèm `If-Match`: trạng thái, header `ETag` mới, thân.
async fn patch_seen(
    app: &TestApp,
    token: &str,
    id: &str,
    seen: &str,
    body: Value,
) -> (StatusCode, Value) {
    let path = format!("/api/v1/auth/oidc-providers/{id}");
    let request = app.request(Method::PATCH, &path).token(token).header("if-match", seen);
    let response = request.json(body).send().await.unwrap();
    (response.status_code(), response.json())
}

async fn etag(app: &TestApp, token: &str, id: &str) -> String {
    let path = format!("/api/v1/auth/oidc-providers/{id}");
    let response = app.get(&path).token(token).send().await.unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
    response.header("etag").to_owned()
}

/// Sửa trường khác không đổi người bảo lãnh; mở rộng nhà cung cấp mà không phải người bảo lãnh thì phải xác nhận, theo đúng
/// bản đã đọc.
#[tokio::test]
async fn chi_nguoi_dat_hay_xac_nhan_noi_phat_la_nguoi_bao_lanh() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let root = verified(&services, "root@example.com").await;
        let manager = manager(&app, &services).await;
        let low = services.users.find_by_email(&services.tenant, "sso@example.com").await;
        let low = json!(low.unwrap().unwrap().id);
        let made = provider(&app, &manager, oidc_body(&fake, "idp", false)).await;
        let id = made["id"].as_str().unwrap();
        assert_eq!(made["configured_by"], low);

        // Quản trị viên đổi tên, thay secret, tắt: vẫn là người cũ bảo lãnh, nên không tự gộp vào quản trị viên.
        for change in [
            json!({"name": "Renamed"}),
            json!({"client_secret": "n3w"}),
            json!({"allow_signup": false}),
            json!({"enabled": false}),
        ] {
            let (status, body) = patch(&app, &admin, id, change).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["data"]["configured_by"], low, "{body}");
        }
        // Bật lại, đổi tên miền, trang quay về…: phải bảo lãnh nơi phát.
        for change in [
            json!({"enabled": true}),
            json!({"allow_signup": true}),
            json!({"allowed_email_domains": ["example.com"]}),
            json!({"redirect_uris": [REDIRECT, "https://app.example.com/other"]}),
            json!({"scopes": "openid email"}),
            json!({"client_id": "mine"}),
            json!({"issuer": "https://id.example.com", "client_secret": "n3w"}),
        ] {
            let (status, body) = patch(&app, &admin, id, change).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert_eq!(body["errors"][0]["field"], "confirm_source", "{body}");
        }
        // Người bảo lãnh sửa của mình thì không bị hỏi.
        let (status, body) = patch(&app, &manager, id, json!({"enabled": true})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(enter(&app, &fake, "s-root", "root@example.com").await, refused());

        // Xác nhận phải nêu đúng bản đã đọc.
        let confirm = json!({"confirm_source": true});
        let (status, body) = patch(&app, &admin, id, confirm.clone()).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{body}");
        assert_eq!(body["code"], "auth.oidc_confirm_needs_version", "{body}");
        let (status, body) = patch_seen(&app, &admin, id, "*", confirm.clone()).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{body}");
        let stale = etag(&app, &admin, id).await;
        let (status, _) = patch(&app, &manager, id, json!({"client_id": "elsewhere"})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = patch_seen(&app, &admin, id, &stale, confirm.clone()).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{body}");
        let back = json!({"client_id": CLIENT_ID});
        let (status, body) = patch(&app, &manager, id, back).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let seen = etag(&app, &admin, id).await;
        let (status, body) = patch_seen(&app, &admin, id, &seen, confirm).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["configured_by"], json!(root), "{body}");
        assert_eq!(enter(&app, &fake, "s-root", "root@example.com").await, OK);

        // Tự đặt đủ nơi phát mới là bảo lãnh nơi mới, không cần xác nhận thêm; đặt một nửa thì nửa kia là của người khác.
        let (status, body) = patch(&app, &manager, id, json!({"client_id": "third"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["errors"][0]["field"], "confirm_source", "{body}");
        let whole = json!({"client_id": "third", "issuer": made["issuer"]});
        let (status, body) = patch(&app, &manager, id, whole).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["configured_by"], low, "{body}");
    })
    .await
    .unwrap();
}

/// Tài khoản tự gộp lúc chưa có quyền gì, rồi lên quyền: liên kết đó ngừng mở tài khoản tới khi người bảo lãnh lại bao trùm nó
/// hay chủ tài khoản tự gắn. Người không có quyền gì không bị ảnh hưởng.
#[tokio::test]
async fn lien_ket_tu_gop_xet_lai_moi_lan_dang_nhap() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, _) = app(test, true).await;
        let ada = verified(&services, "ada@example.com").await;
        let manager = manager(&app, &services).await;
        provider(&app, &manager, oidc_body(&fake, "idp", false)).await;
        let ada_in = async || enter(&app, &fake, "s-ada", "ada@example.com").await;
        assert_eq!(ada_in().await, OK);

        // Role người bảo lãnh không trao được: ngừng mở; gỡ ra thì mở lại.
        let editor = role(&services, "editor", "auth.users.read").await;
        give(&services, ada, vec![editor]).await;
        assert_eq!(ada_in().await, refused());
        give(&services, ada, vec![]).await;
        assert_eq!(ada_in().await, OK);

        // Chỉ đủ điều kiện (chưa kích hoạt) cũng tính.
        let write = services.tenant.db().begin_write().await.unwrap();
        write
            .insert(crate::role::entity::UserRoleRow {
                id: uuid::Uuid::now_v7(),
                tenant_id: TenantKey::new(services.tenant.id()),
                user_id: ada,
                role_id: editor,
                org_id: Some(services.tenant.id().as_uuid()),
                created_at: Timestamp::now(),
                conditions: None,
                eligible: true,
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(ada_in().await, refused());

        // Chủ tài khoản đăng nhập bằng mật khẩu rồi tự gắn: từ đó luôn mở.
        let access = token(&app, "ada@example.com").await;
        let body = json!({"redirect_uri": REDIRECT, "current_password": PASSWORD});
        let request = app.post("/api/v1/auth/me/identities/idp/start").token(&access).json(body);
        let query = started(&request.send().await.unwrap().json());
        let code = approve(&fake, &query, claims(&fake, "idp", "s-ada", "ada@example.com", true));
        let request = app.post("/api/v1/auth/me/identities/idp/callback").token(&access);
        let linked = request.json(finish_body(&code, &query)).send().await.unwrap();
        assert_eq!(linked.status_code(), StatusCode::CREATED, "{}", linked.json());
        assert_eq!(linked.json()["data"]["by_owner"], true, "{}", linked.json());
        assert_eq!(crate::oidc::identity::for_user(&services.tenant, ada).await.unwrap().len(), 1);
        assert_eq!(ada_in().await, OK);
    })
    .await
    .unwrap();
}

/// Tài khoản do nhà cung cấp tạo: như liên kết tự gộp. Người bảo lãnh mất vai thì nó còn mở tài khoản không có quyền gì, và
/// tài khoản có quyền chờ có người bảo lãnh mới.
#[tokio::test]
async fn tai_khoan_do_nha_cung_cap_tao_va_nguoi_bao_lanh_nghi() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let tenant = &services.tenant;
        let manager = manager(&app, &services).await;
        let low = services.users.find_by_email(tenant, "sso@example.com").await.unwrap().unwrap();
        let sso = services.roles.user_roles(tenant, low.id).await.unwrap()[0].id;
        let mut body = oidc_body(&fake, "idp", true);
        body["default_role_id"] = json!(sso);
        let made = provider(&app, &manager, body).await;
        let grace = async || enter(&app, &fake, "s-grace", "grace@example.com").await;
        assert_eq!(grace().await, OK);
        assert_eq!(grace().await, OK, "role mặc định nằm trong quyền người bảo lãnh");
        let id = services.users.find_by_email(tenant, "grace@example.com").await.unwrap();
        let id = id.unwrap().id;
        let editor = role(&services, "editor", "auth.users.read").await;
        give(&services, id, vec![sso, editor]).await;
        assert_eq!(grace().await, refused());
        give(&services, id, vec![sso]).await;
        assert_eq!(grace().await, OK);

        // Người bảo lãnh nghỉ việc.
        services.users.delete(tenant, Actor::system(), low.id).await.unwrap();
        assert_eq!(grace().await, refused());
        give(&services, id, vec![]).await;
        assert_eq!(grace().await, OK, "không có quyền gì thì không ai bị khoá");
        give(&services, id, vec![sso]).await;
        let provider = made["id"].as_str().unwrap();
        let seen = etag(&app, &admin, provider).await;
        let confirm = json!({"confirm_source": true});
        let (status, body) = patch_seen(&app, &admin, provider, &seen, confirm).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(grace().await, OK);
    })
    .await
    .unwrap();
}

/// Quyền vào khách khác cũng tính: nhân sự nền tảng không giữ role nào mà có lần cấp hỗ trợ còn hạn thì liên kết tự gộp cần
/// người bảo lãnh trao được role của lần cấp đó. Lần cấp hết hạn: mở lại.
#[tokio::test]
async fn lan_cap_ho_tro_con_han_cung_tinh() {
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, _) = app(test, true).await;
        let tenant = &services.tenant;
        assert!(tenant.is_platform());
        let ada = verified(&services, "ada@example.com").await;
        let manager = manager(&app, &services).await;
        provider(&app, &manager, oidc_body(&fake, "idp", false)).await;
        assert_eq!(enter(&app, &fake, "s-ada", "ada@example.com").await, OK);
        let editor = role(&services, "editor", "auth.users.read").await;
        for (hours, expected) in [(1, refused()), (-1, OK)] {
            let now = Timestamp::now();
            let write = tenant.db().begin_write().await.unwrap();
            write.delete::<crate::support::SupportGrantRow>().exec().await.unwrap();
            write
                .insert(crate::support::SupportGrantRow {
                    tenant_id: TenantKey::new(tenant.id()),
                    id: uuid::Uuid::now_v7(),
                    target_tenant_id: uuid::Uuid::now_v7(),
                    staff_user_id: ada,
                    role_id: editor,
                    basis: "support".to_owned(),
                    reason: "Ticket 1".to_owned(),
                    legal_reference: None,
                    granted_by: None,
                    starts_at: now - Duration::from_hours(2),
                    expires_at: now + Duration::from_hours(hours),
                    first_used_at: None,
                    revoked_at: None,
                    revoked_by: None,
                    revoked_by_tenant: false,
                    created_at: now,
                    scope: "write".to_owned(),
                    request_id: None,
                    withhold_notice: false,
                    expiry_recorded: false,
                    permissions: None,
                })
                .exec()
                .await
                .unwrap();
            write.commit().await.unwrap();
            assert_eq!(enter(&app, &fake, "s-ada", "ada@example.com").await, expected);
        }
    })
    .await
    .unwrap();
}

/// Nút mặc định ngừng hoạt động: không khai được nhà cung cấp trao role ở đó, và nhà cung cấp khai từ trước không tạo tài
/// khoản nữa; vẫn tắt được nó.
#[tokio::test]
async fn nut_mac_dinh_ngung_hoat_dong() {
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    TestDatabase::run(async |test| {
        let fake = fake_server().await;
        let (app, services, admin) = app(test, true).await;
        let tenant = &services.tenant;
        let unit = OrgId::from_uuid(uuid::Uuid::now_v7());
        let all = autoxide_testkit::all_tenants(&services.database);
        let write = all.begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), unit, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let editor = role(&services, "editor", "auth.users.read").await;
        let body = |slug: &str| {
            let mut body = oidc_body(&fake, slug, true);
            body["default_role_id"] = json!(editor);
            body["default_org_id"] = json!(unit.as_uuid());
            body
        };
        let made = provider(&app, &admin, body("idp")).await;
        let write = all.begin_write().await.unwrap();
        OrgTree::set_writable(&write, tenant.id(), unit, false).await.unwrap();
        write.commit().await.unwrap();

        let code = enter(&app, &fake, "s-1", "grace@example.com").await;
        assert_eq!(code, (403, "auth.oidc_default_role_unavailable".to_owned()));
        assert!(services.users.find_by_email(tenant, "grace@example.com").await.unwrap().is_none());
        let request = app.post("/api/v1/auth/oidc-providers").token(&admin).json(body("two"));
        let refused = request.send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.json());
        assert_eq!(refused.json()["code"], "org_frozen");
        let off = json!({"enabled": false});
        let (status, body) = patch(&app, &admin, made["id"].as_str().unwrap(), off).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}
