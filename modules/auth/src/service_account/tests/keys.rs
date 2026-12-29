//! API key của tài khoản dịch vụ: quyền bị kẹp, người tạo phải bao trùm và vừa xác nhận lại, key hành động với tư
//! cách tài khoản dịch vụ, khoá là mọi key chết ngay; người thật không tạo được key loại `service`.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use super::{create, give, role, root};
use crate::api::{Accounts, NewAccount};
use crate::api_key::NewApiKey;
use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::session::entity::RefreshTokenRow;

/// Key mới với `permissions`, xác nhận bằng mật khẩu của người tạo.
pub(in crate::service_account) fn new_key(permissions: &[&str]) -> NewApiKey {
    NewApiKey {
        records: None,
        allowed_ips: Vec::new(),
        kind: autoxide_kernel::access::ActorKind::Service,
        org_id: None,
        name: "sync".to_owned(),
        permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
        expires_at: None,
        current_password: PASSWORD.to_owned(),
        second_factor: None,
    }
}

#[tokio::test]
async fn key_hanh_dong_voi_tu_cach_tai_khoan_dich_vu() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        root(&services).await;
        let boss = bearer(&app, "root@example.com", PASSWORD).await;
        let id = create(&app, &boss, "sync").await;
        let perms = ["auth.users.read", "auth.service_accounts.read", "auth.service_accounts.manage"];
        let worker = role(&services, "worker", &perms, false).await;
        let (status, answer) = give(&app, &services, &boss, &id, &[worker]).await;
        assert_eq!(status, StatusCode::OK, "{answer}");

        let keys = format!("/service-accounts/{id}/api-keys");
        // Permission tài khoản dịch vụ không có: không trao cho key dù người tạo có.
        let body = json!({"name": "prod", "permissions": ["auth.roles.read"], "current_password": PASSWORD});
        let (status, _, refused) = call(&app, "POST", &keys, Some(&boss), Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(
            (refused["errors"][0]["field"].as_str(), refused["errors"][0]["code"].as_str()),
            (Some("permissions[0]"), Some("not_granted"))
        );
        // Xác nhận lại bằng mật khẩu của NGƯỜI TẠO.
        let body = json!({"name": "prod", "permissions": ["auth.users.read"], "current_password": "wrong one"});
        let (status, _, refused) = call(&app, "POST", &keys, Some(&boss), Some(body)).await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::BAD_REQUEST, Some("auth.wrong_password")));
        // Không rào theo bản ghi, không chọn loại: thân request không có các ô đó.
        let body = json!({"name": "prod", "permissions": ["auth.users.read"], "current_password": PASSWORD, "kind": "agent"});
        let (status, _, _) = call(&app, "POST", &keys, Some(&boss), Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let body = json!({"name": "prod", "permissions": ["auth.users.read", "auth.service_accounts.manage"], "current_password": PASSWORD});
        let (status, headers, made) = call(&app, "POST", &keys, Some(&boss), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(&headers["cache-control"], "no-store");
        assert_eq!(made["data"]["kind"], "service");
        let key_id = made["data"]["id"].as_str().unwrap().to_owned();
        let key = format!("Bearer {}", made["data"]["key"].as_str().unwrap());
        let (status, _, listed) = call(&app, "GET", &keys, Some(&boss), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed["data"][0]["id"], json!(key_id));
        assert!(listed["data"][0].get("key").is_none());
        // Key của người quản lý không lẫn vào: danh sách key của chính root trống.
        let (_, _, own) = call(&app, "GET", "/api-keys", Some(&boss), None).await;
        assert!(own["data"].as_array().unwrap().is_empty(), "{own}");

        // Key làm việc với tư cách tài khoản dịch vụ; audit ghi đúng bên gọi.
        let (status, _, users) = call(&app, "GET", "/users", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK, "{users}");
        let child = json!({"name": "child"});
        let (status, _, made) = call(&app, "POST", "/service-accounts", Some(&key), Some(child)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let child_id = made["data"]["id"].as_str().unwrap().to_owned();
        let rows: Vec<(Option<String>, Option<Uuid>, Option<Uuid>)> = services
            .tenant
            .db()
            .read_latest()
            .sql("SELECT actor_kind, actor_user_id, actor_api_key_id FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.service_account_created' AND subject = :subject")
            .bind("subject", format!("auth.user:{child_id}"))
            .all()
            .await
            .unwrap();
        let sa: Uuid = id.parse().unwrap();
        let key_uuid: Uuid = key_id.parse().unwrap();
        assert_eq!(rows, [(Some("service".to_owned()), Some(sa), Some(key_uuid))]);
        // Key không tạo được key, kể cả cho chính nó.
        let body = json!({"name": "more", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, refused) = call(&app, "POST", &keys, Some(&key), Some(body)).await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::FORBIDDEN, Some("auth.api_key_cannot_create_keys")));

        // Người thật không tạo được key loại `service`.
        let body = json!({"name": "mine", "kind": "service", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, refused) = call(&app, "POST", "/api-keys", Some(&boss), Some(body)).await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("auth.api_key_kind_reserved")));
        assert_eq!(refused["errors"][0]["field"], "kind");

        // Khoá: mọi key chết ngay ở request kế tiếp, không sống lại khi mở khoá; khi đang khoá không tạo được key.
        let path = format!("/service-accounts/{id}");
        let (status, _, off) = call(&app, "PATCH", &path, Some(&boss), Some(json!({"disabled": true}))).await;
        assert_eq!(status, StatusCode::OK, "{off}");
        assert!(off["data"]["disabled_at"].is_string());
        let (status, _, dead) = call(&app, "GET", "/users", Some(&key), None).await;
        assert_eq!((status, dead["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("auth.invalid_api_key")));
        let body = json!({"name": "again", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, refused) = call(&app, "POST", &keys, Some(&boss), Some(body)).await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::FORBIDDEN, Some("auth.user_disabled")));
        let (status, _, _) = call(&app, "PATCH", &path, Some(&boss), Some(json!({"disabled": false}))).await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, listed) = call(&app, "GET", &keys, Some(&boss), None).await;
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
        let (status, _, _) = call(&app, "GET", "/users", Some(&key), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}

/// Người tạo key phải bao trùm mọi quyền của tài khoản dịch vụ, có chính permission trao cho key, và vừa xác nhận lại.
#[tokio::test]
async fn nguoi_tao_phai_bao_trum_va_vua_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        root(&services).await;
        let boss = bearer(&app, "root@example.com", PASSWORD).await;
        let eve = NewAccount {
            email: "eve@example.com".to_owned(),
            name: "Eve".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: false,
        };
        let eve = Accounts::create(services.users.as_ref(), &tenant, eve).await.unwrap();
        let perms = ["auth.service_accounts.manage", "auth.service_accounts.read", "auth.users.read"];
        let keeper = role(&services, "keeper", &perms, false).await;
        services.roles.set_user_roles(&tenant, autoxide_kernel::event::Actor::system(), eve.id, vec![keeper]).await.unwrap();
        let roles_reader = role(&services, "roles-reader", &["auth.roles.read"], false).await;
        let users_reader = role(&services, "users-reader", &["auth.users.read"], false).await;
        let strong = create(&app, &boss, "strong").await;
        give(&app, &services, &boss, &strong, &[roles_reader]).await;
        let weak = create(&app, &boss, "weak").await;
        give(&app, &services, &boss, &weak, &[users_reader]).await;

        let body = json!({"email": "eve@example.com", "password": PASSWORD});
        let (_, _, login) = call(&app, "POST", "/login", None, Some(body)).await;
        let session = format!("Bearer {}", login["data"]["access_token"].as_str().unwrap());
        let key = |permission: &str| json!({"name": "k", "permissions": [permission], "current_password": PASSWORD});

        let path = format!("/service-accounts/{strong}/api-keys");
        let (status, _, refused) = call(&app, "POST", &path, Some(&session), Some(key("auth.roles.read"))).await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::FORBIDDEN, Some("auth.target_has_more_permissions")));
        let path = format!("/service-accounts/{weak}/api-keys");
        let (status, _, refused) =
            call(&app, "POST", &path, Some(&session), Some(key("auth.service_accounts.read"))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        let (status, _, made) = call(&app, "POST", &path, Some(&session), Some(key("auth.users.read"))).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        // Không tác động lên tài khoản dịch vụ quyền cao hơn mình.
        let (status, _, refused) =
            call(&app, "DELETE", &format!("/service-accounts/{strong}"), Some(&session), None).await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::FORBIDDEN, Some("auth.target_has_more_permissions")));

        // Phiên đã 20 phút (refresh mang `auth_time` cũ): tạo key đòi xác nhận lại.
        let old = Timestamp::now() - Duration::from_mins(20);
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::AUTHENTICATED_AT, Some(old))
            .filter(RefreshTokenRow::USER_ID.eq(eve.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let body = json!({"refresh_token": login["data"]["refresh_token"]});
        let (status, _, renewed) = call(&app, "POST", "/refresh", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{renewed}");
        let stale = format!("Bearer {}", renewed["data"]["access_token"].as_str().unwrap());
        let (status, _, refused) = call(&app, "POST", &path, Some(&stale), Some(key("auth.users.read"))).await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("step_up_required")));
    })
    .await
    .unwrap();
}

/// Người tạo có membership có điều kiện (chỉ từ một dải IP): không trao cho tài khoản dịch vụ key dùng được mọi nơi.
#[tokio::test]
async fn nguoi_tao_co_dieu_kien_khong_tao_duoc_key() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let root_id = {
            let root = NewAccount {
                email: "root@example.com".to_owned(),
                name: "Root".to_owned(),
                password: Some(PASSWORD.to_owned()),
                admin: true,
            };
            Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap().id
        };
        let boss = services.roles.principal(&tenant, root_id).await.unwrap();
        let eve = NewAccount {
            email: "eve@example.com".to_owned(),
            name: "Eve".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: false,
        };
        let eve = Accounts::create(services.users.as_ref(), &tenant, eve).await.unwrap();
        let perms = ["auth.service_accounts.manage", "auth.users.read"];
        let keeper = role(&services, "keeper", &perms, false).await;
        let office = crate::role::conditions::Conditions {
            allowed_ips: vec!["203.0.113.0/24".to_owned()],
            hours: None,
        };
        let write = crate::role::MembershipWrite {
            org_id: tenant.id().as_uuid(),
            role_ids: vec![keeper],
            conditions: Some(office),
            eligible: Vec::new(),
        };
        services
            .roles
            .set_conditional_memberships(&tenant, &boss, eve.id, vec![write])
            .await
            .unwrap();
        let accounts = crate::service_account::ServiceAccounts {
            users: &services.users,
            roles: &services.roles,
        };
        let account = accounts.create(&tenant, &boss, "sync".to_owned()).await.unwrap();
        let reader = role(&services, "reader", &["auth.users.read"], false).await;
        services
            .roles
            .set_memberships(
                &tenant,
                &boss,
                account.id,
                vec![(tenant.id().as_uuid(), vec![reader])],
            )
            .await
            .unwrap();
        // Quyền của phiên Eve ở văn phòng (điều kiện coi như thoả): kiểm trước giao dịch qua được, kiểm dưới khoá thì không.
        let read = tenant.db().read_latest();
        let eve_now = services.roles.lasting_principal_on(&read, &tenant, eve.id).await.unwrap();
        let refused = services
            .api_keys
            .create_for_service_account(
                &tenant,
                &eve_now,
                account.id,
                new_key(&["auth.users.read"]),
            )
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.service_account_key_conditions", "{refused:?}");
        let made = services
            .api_keys
            .create_for_service_account(&tenant, &boss, account.id, new_key(&["auth.users.read"]))
            .await
            .unwrap();
        assert_eq!(made.key.user_id, account.id);
    })
    .await
    .unwrap();
}
