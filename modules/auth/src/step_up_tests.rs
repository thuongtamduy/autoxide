//! Xác nhận lại cho việc nhạy cảm, qua REST với module `auth`
//! thật, trên cả SQLite và Postgres: phiên cũ bị đòi xác nhận lại cho permission nhạy cảm, xác nhận
//! xong thì làm được (kể cả sau refresh), khách tắt thì không đòi, API key không bị đòi.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, call};
use crate::session::entity::RefreshTokenRow;

/// Thu hồi key của người khác (`auth.api_keys.manage`, `risk = destructive`): key không có thì 404,
/// tức là đã qua bước kiểm quyền.
const REVOKE: &str = "/all-api-keys/0193e3a4-7b1c-7f00-9a51-6f2b8c0d4e11";

async fn login(app: &autoxide_testkit::TestApp, email: &str) -> Value {
    let body = json!({"email": email, "password": PASSWORD});
    let (status, _, answer) = call(app, "POST", "/login", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["data"].clone()
}

#[tokio::test]
async fn viec_nhay_cam_doi_xac_thuc_lai() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap();
        let tokens = login(&app, "root@example.com").await;
        let fresh = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        // Vừa đăng nhập: việc nhạy cảm (`auth.api_keys.manage`, `risk = destructive`) làm được.
        let (status, _, _) = call(&app, "DELETE", REVOKE, Some(&fresh), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Phiên đã 20 phút: refresh cấp token mang `auth_time` cũ.
        let old = Timestamp::now() - Duration::from_mins(20);
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::AUTHENTICATED_AT, Some(old))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let body = json!({"refresh_token": tokens["refresh_token"]});
        let (status, _, renewed) = call(&app, "POST", "/refresh", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{renewed}");
        let stale = format!("Bearer {}", renewed["data"]["access_token"].as_str().unwrap());
        let (status, headers, refused) = call(&app, "DELETE", REVOKE, Some(&stale), None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required"))
        );
        let challenge = &headers["www-authenticate"];
        assert!(challenge.contains("insufficient_user_authentication"), "{challenge}");
        assert!(challenge.contains("max_age=900"), "{challenge}");
        // Việc thường, cả đọc dữ liệu cá nhân (`auth.users.read`), vẫn làm được.
        let (status, _, _) = call(&app, "GET", "/roles", Some(&stale), None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = call(&app, "GET", "/users", Some(&stale), None).await;
        assert_eq!(status, StatusCode::OK);

        // Xác nhận lại: nhận access token mới, việc nhạy cảm làm được ngay.
        let proof = json!({"method": "password", "password": PASSWORD});
        let (status, _, confirmed) =
            call(&app, "POST", "/me/reauth", Some(&stale), Some(proof)).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        let again = format!("Bearer {}", confirmed["data"]["access_token"].as_str().unwrap());
        let (status, _, _) = call(&app, "DELETE", REVOKE, Some(&again), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Refresh sau đó giữ lần xác nhận.
        let body = json!({"refresh_token": renewed["data"]["refresh_token"]});
        let (status, _, kept) = call(&app, "POST", "/refresh", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{kept}");
        let kept = format!("Bearer {}", kept["data"]["access_token"].as_str().unwrap());
        let (status, _, _) = call(&app, "DELETE", REVOKE, Some(&kept), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Khách tắt `auth.step_up`: token cũ cũng làm được.
        let answer = app
            .request(autoxide_testkit::http::Method::PUT, "/api/v1/kernel/settings/auth.step_up")
            .header("authorization", &again)
            .json(json!({"value": "false"}))
            .send()
            .await
            .unwrap();
        assert!(answer.status_code().is_success(), "{answer:?}");
        let (status, _, _) = call(&app, "DELETE", REVOKE, Some(&stale), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Đặt cấu hình theo khách `key` = `value` bằng token `bearer` (cần step-up nếu nhạy cảm).
async fn set_setting(app: &autoxide_testkit::TestApp, bearer: &str, key: &str, value: &str) {
    let answer = app
        .request(autoxide_testkit::http::Method::PUT, &format!("/api/v1/kernel/settings/{key}"))
        .header("authorization", bearer)
        .json(json!({"value": value}))
        .send()
        .await
        .unwrap();
    assert!(answer.status_code().is_success(), "{answer:?}");
}

/// Ghi lần xác thực gần nhất (`at`, `acr`) vào mọi phiên rồi refresh `tokens`: token mới mang đúng các giá trị đó.
async fn renewed_with(
    app: &autoxide_testkit::TestApp,
    tenant: &autoxide_kernel::tenancy::TenantContext,
    tokens: &Value,
    at: Timestamp,
    acr: &str,
) -> Value {
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<RefreshTokenRow>()
        .set(RefreshTokenRow::AUTHENTICATED_AT, Some(at))
        .set(RefreshTokenRow::AUTHENTICATED_ACR, Some(acr.to_owned()))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let body = json!({"refresh_token": tokens["refresh_token"]});
    let (status, _, renewed) = call(app, "POST", "/refresh", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    renewed["data"].clone()
}

/// Khách đòi yếu tố thứ hai (`auth.step_up = multi_factor`, RFC 9470 `acr_values`): lần xác thực bằng mật khẩu
/// không đủ, dù vừa xong; lần có passkey / mã MFA (`acr` = `mfa`, giữ qua refresh) thì đủ. Khách đánh dấu thêm
/// permission thường (`auth.step_up_permissions`): permission đó cũng bị đòi.
#[tokio::test]
async fn khach_doi_yeu_to_thu_hai_va_danh_dau_them_quyen() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap();
        let tokens = login(&app, "root@example.com").await;
        let fresh = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        set_setting(&app, &fresh, "auth.step_up", "multi_factor").await;

        // Phiên chỉ có mật khẩu không tự hạ được chính sách (đổi `auth.step_up` cũng đòi xác nhận lại đủ mạnh).
        let answer = app
            .request(autoxide_testkit::http::Method::PUT, "/api/v1/kernel/settings/auth.step_up")
            .header("authorization", &fresh)
            .json(json!({"value": "true"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNAUTHORIZED, "{answer:?}");
        // Vừa đăng nhập bằng mật khẩu: chưa đủ mạnh.
        let (status, headers, refused) = call(&app, "DELETE", REVOKE, Some(&fresh), None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required"))
        );
        let challenge = &headers["www-authenticate"];
        assert!(challenge.contains("acr_values=\"mfa\""), "{challenge}");
        assert!(!refused["detail"].as_str().unwrap().contains("password"), "{refused}");
        // Xác nhận lại bằng mật khẩu: vẫn chưa đủ.
        let proof = json!({"method": "password", "password": PASSWORD});
        let (status, _, confirmed) =
            call(&app, "POST", "/me/reauth", Some(&fresh), Some(proof)).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        let by_password = format!("Bearer {}", confirmed["data"]["access_token"].as_str().unwrap());
        let (status, _, _) = call(&app, "DELETE", REVOKE, Some(&by_password), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Phiên vừa xác thực có yếu tố thứ hai (giữ qua refresh): đủ.
        let strong = renewed_with(&app, &tenant, &tokens, Timestamp::now(), "mfa").await;
        let strong_bearer = format!("Bearer {}", strong["access_token"].as_str().unwrap());
        let (status, _, _) = call(&app, "DELETE", REVOKE, Some(&strong_bearer), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Có yếu tố thứ hai nhưng đã cũ: không đủ.
        let old = Timestamp::now() - Duration::from_mins(20);
        let stale = renewed_with(&app, &tenant, &strong, old, "mfa").await;
        let stale_bearer = format!("Bearer {}", stale["access_token"].as_str().unwrap());
        let (status, _, _) = call(&app, "DELETE", REVOKE, Some(&stale_bearer), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Khách đánh dấu `auth.roles.read` (risk thấp): đọc role giờ cũng đòi xác nhận lại.
        let (status, _, _) = call(&app, "GET", "/roles", Some(&stale_bearer), None).await;
        assert_eq!(status, StatusCode::OK);
        let current = renewed_with(&app, &tenant, &stale, Timestamp::now(), "mfa").await;
        let current = format!("Bearer {}", current["access_token"].as_str().unwrap());
        set_setting(&app, &current, "auth.step_up_permissions", "auth.roles.read").await;
        let (status, _, refused) = call(&app, "GET", "/roles", Some(&stale_bearer), None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{refused}"
        );
        let (status, _, _) = call(&app, "GET", "/roles", Some(&current), None).await;
        assert_eq!(status, StatusCode::OK);
        // Giá trị sai bị từ chối lúc lưu.
        let answer = app
            .request(
                autoxide_testkit::http::Method::PUT,
                "/api/v1/kernel/settings/auth.step_up_permissions",
            )
            .header("authorization", &current)
            .json(json!({"value": "Not A Permission"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{answer:?}");
    })
    .await
    .unwrap();
}

/// Duyệt API key (`auth.api_keys.approve`, `risk = sensitive_data`) trao quyền vào cho một chương trình: phiên cũ bị
/// đòi xác nhận lại (dù `sensitive_data` không tự đòi), xác nhận xong thì duyệt được. Xem hộp key chờ duyệt vẫn làm
/// được bằng phiên cũ (xem không bị hỏi).
#[tokio::test]
async fn duyet_api_key_doi_xac_thuc_lai() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::event::Actor;
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap();
        let staff = NewAccount {
            email: "eve@example.com".to_owned(),
            name: "Eve".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: false,
        };
        let staff = Accounts::create(services.users.as_ref(), &tenant, staff).await.unwrap();
        let reader = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            grants: Vec::new(),
            name: "reader".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
        };
        let reader = services.roles.create(&tenant, Actor::system(), reader).await.unwrap();
        services
            .roles
            .set_user_roles(&tenant, Actor::system(), staff.id, vec![reader.id])
            .await
            .unwrap();
        let tokens = login(&app, "root@example.com").await;
        let fresh = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        set_setting(&app, &fresh, "auth.api_keys.require_approval", "true").await;
        let staff_tokens = login(&app, "eve@example.com").await;
        let staff_bearer = format!("Bearer {}", staff_tokens["access_token"].as_str().unwrap());
        let body = json!({"name": "report", "permissions": ["auth.users.read"], "current_password": PASSWORD});
        let (status, _, made) = call(&app, "POST", "/api-keys", Some(&staff_bearer), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(made["data"]["status"], "pending");
        let approve = format!("/all-api-keys/{}/approve", made["data"]["id"].as_str().unwrap());
        let key = format!("Bearer {}", made["data"]["key"].as_str().unwrap());

        // Phiên của quản trị đã 20 phút.
        let old = Timestamp::now() - Duration::from_mins(20);
        let stale = renewed_with(&app, &tenant, &tokens, old, "pwd").await;
        let stale_bearer = format!("Bearer {}", stale["access_token"].as_str().unwrap());
        // Phiên cũ không tắt được bước duyệt key (đổi hay xoá cấu hình).
        let answer = app
            .request(
                autoxide_testkit::http::Method::PUT,
                "/api/v1/kernel/settings/auth.api_keys.require_approval",
            )
            .header("authorization", &stale_bearer)
            .json(json!({"value": "false"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNAUTHORIZED, "{answer:?}");
        let answer = app
            .request(
                autoxide_testkit::http::Method::DELETE,
                "/api/v1/kernel/settings/auth.api_keys.require_approval",
            )
            .header("authorization", &stale_bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNAUTHORIZED, "{answer:?}");
        // Xem hộp key chờ duyệt: không bị hỏi.
        let (status, _, inbox) =
            call(&app, "GET", "/all-api-keys?status=pending", Some(&stale_bearer), None).await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        assert_eq!(inbox["data"].as_array().unwrap().len(), 1);
        // Duyệt: bị đòi xác nhận lại, key vẫn chưa dùng được.
        let (status, headers, refused) = call(&app, "POST", &approve, Some(&stale_bearer), None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{refused}"
        );
        assert!(headers["www-authenticate"].contains("insufficient_user_authentication"));
        assert!(refused["detail"].as_str().unwrap().contains("auth.api_keys.approve"), "{refused}");
        let (status, _, waiting) = call(&app, "GET", "/users", Some(&key), None).await;
        assert_eq!(
            (status, waiting["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.api_key_pending"))
        );

        // Xác nhận lại: duyệt được, key chạy.
        let proof = json!({"method": "password", "password": PASSWORD});
        let (status, _, confirmed) =
            call(&app, "POST", "/me/reauth", Some(&stale_bearer), Some(proof)).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        let again = format!("Bearer {}", confirmed["data"]["access_token"].as_str().unwrap());
        let (status, _, approved) = call(&app, "POST", &approve, Some(&again), None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["data"]["status"], "active");
        let (status, _, _) = call(&app, "GET", "/users", Some(&key), None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Điều kiện trên membership: role chỉ có hiệu lực khi request đến từ dải IP được phép; ngoài dải thì
/// mất quyền ngay ở request đó. API key của người đó cũng theo điều kiện (không là đường vòng). Điều kiện còn
/// nguyên khi role ở nút đó được gán lại bằng đường cũ `PUT /users/{id}/roles`.
#[tokio::test]
async fn dieu_kien_ip_tren_membership() {
    TestDatabase::run(async |test| {
        let (app, services) = crate::http::test_support::app_built(test, false, |builder| {
            builder
                .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
                .setting("AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT", "1")
        })
        .await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap();
        let admin = login(&app, "root@example.com").await;
        let admin = format!("Bearer {}", admin["access_token"].as_str().unwrap());
        let body = json!({"name": "office_reader", "permissions": ["auth.users.read"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        let unit = tenant.id().as_uuid();
        let memberships = json!({"memberships": [{
            "org_id": unit,
            "role_ids": [role["data"]["id"]],
            "conditions": {"allowed_ips": ["203.0.113.0/24"]},
        }]});
        let path = format!("/users/{}/memberships", ada.id);
        let (status, _, saved) =
            call(&app, "PUT", &path, Some(&admin), Some(memberships.clone())).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["data"][0]["conditions"]["allowed_ips"], json!(["203.0.113.0/24"]));

        let tokens = login(&app, "ada@example.com").await;
        let bearer = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        let from = |ip: &'static str| {
            let bearer = bearer.clone();
            let app = &app;
            async move {
                let headers = [("authorization", bearer.as_str()), ("x-forwarded-for", ip)];
                crate::http::test_support::call_with(app, "GET", "/users", &headers, None).await.0
            }
        };
        assert_eq!(from("203.0.113.9").await, StatusCode::OK);
        assert_eq!(from("198.51.100.1").await, StatusCode::FORBIDDEN);

        // Người có điều kiện không tự gỡ điều kiện của mình, kể cả khi đang trong dải.
        let manager = json!({"name": "manager", "permissions": ["auth.users.read", "auth.roles.manage", "auth.roles.read"]});
        let (status, _, manager) = call(&app, "POST", "/roles", Some(&admin), Some(manager)).await;
        assert_eq!(status, StatusCode::CREATED, "{manager}");
        let fenced = json!({"memberships": [{
            "org_id": unit,
            "role_ids": [manager["data"]["id"]],
            "conditions": {"allowed_ips": ["203.0.113.0/24"]},
        }]});
        let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(fenced)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let open = json!({"memberships": [{"org_id": unit, "role_ids": [manager["data"]["id"]], "conditions": null}]});
        let headers = [("authorization", bearer.as_str()), ("x-forwarded-for", "203.0.113.9")];
        let (status, _, refused) = crate::http::test_support::call_with(
            &app, "PUT", &path, &headers, Some(open),
        )
        .await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.own_conditions")),
            "{refused}"
        );
        // Giữ nguyên điều kiện nhưng tự cấp thêm role (ở đâu cũng vậy): cũng bị từ chối — đường vòng qua điều kiện.
        let more = json!({"memberships": [{
            "org_id": unit,
            "role_ids": [manager["data"]["id"], role["data"]["id"]],
            "conditions": {"allowed_ips": ["203.0.113.0/24"]},
        }]});
        let (status, _, refused) = crate::http::test_support::call_with(
            &app, "PUT", &path, &headers, Some(more),
        )
        .await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.own_conditions")),
            "{refused}"
        );
        let (status, _, saved) =
            call(&app, "PUT", &path, Some(&admin), Some(memberships.clone())).await;
        assert_eq!(status, StatusCode::OK, "{saved}");

        // Điều kiện sai: gom mọi lỗi một lần.
        let bad = json!({"memberships": [{
            "org_id": unit,
            "role_ids": [role["data"]["id"]],
            "conditions": {"allowed_ips": ["x"], "hours": {"days": [9], "from": "18:00", "to": "08:00", "time_zone": "Asia/Ho_Chi_Minh"}},
        }]});
        let (status, _, refused) = call(&app, "PUT", &path, Some(&admin), Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["errors"].as_array().unwrap().len(), 3, "{refused}");

        // Gán lại ở nút gốc bằng đường cũ: điều kiện của nút vẫn giữ.
        let roles = json!({"role_ids": [role["data"]["id"]]});
        let (status, _, kept) =
            call(&app, "PUT", &format!("/users/{}/roles", ada.id), Some(&admin), Some(roles)).await;
        assert_eq!(status, StatusCode::OK, "{kept}");
        assert_eq!(from("198.51.100.1").await, StatusCode::FORBIDDEN);
        let (_, _, listed) = call(&app, "GET", &path, Some(&admin), None).await;
        assert_eq!(listed["data"][0]["conditions"]["allowed_ips"], json!(["203.0.113.0/24"]));

        // `PUT` thiếu `conditions`: giữ điều kiện đang có (không lặng lẽ gỡ rào); `null` mới gỡ.
        let omitted = json!({"memberships": [{"org_id": unit, "role_ids": [role["data"]["id"]]}]});
        let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(omitted)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["data"][0]["conditions"]["allowed_ips"], json!(["203.0.113.0/24"]));
        assert_eq!(from("198.51.100.1").await, StatusCode::FORBIDDEN);
        let cleared = json!({"memberships": [{"org_id": unit, "role_ids": [role["data"]["id"]], "conditions": null}]});
        let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(cleared)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["data"][0]["conditions"], Value::Null, "{saved}");
        assert_eq!(from("198.51.100.1").await, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// `principal_of` THẬT của module (đường không có request: người luật tự động chạy thay) mang danh sách khách đánh dấu
/// ở dạng không đòi — trước chỉ có test gọi thẳng `StepUpPolicy::marked_only`, không qua `RequestAuthenticator`.
#[tokio::test]
async fn principal_of_that_mang_danh_sach_khach_danh_dau() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let root = Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap();
        let tokens = login(&app, "root@example.com").await;
        let bearer = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        let authenticator =
            app.modules().api::<dyn autoxide_kernel::unstable::access::Authenticator>().unwrap();
        let before = authenticator.principal_of(&tenant, root.id).await.unwrap().unwrap();
        assert!(before.step_up().is_none(), "chưa đánh dấu: không gắn gì");
        set_setting(&app, &bearer, "auth.step_up_permissions", "auth.roles.read").await;
        let after = authenticator.principal_of(&tenant, root.id).await.unwrap().unwrap();
        let step_up = after.step_up().expect("mang danh sách đánh dấu");
        assert!(step_up.is_marked("auth.roles.read"), "{step_up:?}");
        assert!(!step_up.is_enforced(), "không đòi khi tự dùng (như job)");
    })
    .await
    .unwrap();
}

/// Luật tự động chạy thay người dùng (`acting_principal_of`): khung giờ của membership có điều kiện xét theo lúc chạy —
/// ngoài giờ thì không có permission của nút đó (trước đây ngoài request luôn coi là thoả); dải IP không xét (việc chạy
/// ngầm không có địa chỉ). Quyền thường trực (`principal_of`, để giao việc / nhắc tên) không đổi.
#[tokio::test]
async fn luat_tu_dong_chay_thay_xet_khung_gio_luc_chay() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &tenant, root).await.unwrap();
        let tokens = login(&app, "root@example.com").await;
        let admin = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        let body = json!({"name": "reader", "permissions": ["auth.users.read"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        // Mọi ngày trừ hôm nay và ngày mai (UTC): khung giờ không thoả lúc chạy test, kể cả khi qua nửa đêm giữa chừng.
        let utc = autoxide_kernel::time::TimeZone::get("UTC").unwrap();
        let today = Timestamp::now().to_local(&utc).day_of_week().number_from_monday();
        let tomorrow = today % 7 + 1;
        let days: Vec<i8> = (1..=7).filter(|day| *day != today && *day != tomorrow).collect();
        let person = async |email: &str, conditions: Value| {
            let input = crate::user::NewUser {
                email: email.to_owned(),
                name: email.to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            let user = services
                .users
                .create(&tenant, autoxide_kernel::event::Actor::system(), input)
                .await
                .unwrap();
            let memberships = json!({"memberships": [{
                "org_id": tenant.id().as_uuid(),
                "role_ids": [role["data"]["id"]],
                "conditions": conditions,
            }]});
            let path = format!("/users/{}/memberships", user.id);
            let (status, _, saved) =
                call(&app, "PUT", &path, Some(&admin), Some(memberships)).await;
            assert_eq!(status, StatusCode::OK, "{saved}");
            user.id
        };
        let hours =
            json!({"hours": {"days": days, "from": "00:00", "to": "24:00", "time_zone": "UTC"}});
        let night = person("night@example.com", hours).await;
        let office = person("office@example.com", json!({"allowed_ips": ["203.0.113.0/24"]})).await;
        let authenticator =
            app.modules().api::<dyn autoxide_kernel::unstable::access::Authenticator>().unwrap();
        let standing = authenticator.principal_of(&tenant, night).await.unwrap().unwrap();
        assert!(standing.allows("auth.users.read"), "quyền thường trực không đổi");
        let acting = authenticator.acting_principal_of(&tenant, night).await.unwrap().unwrap();
        assert!(!acting.allows("auth.users.read"), "ngoài giờ: luật tự động không có quyền");
        let acting = authenticator.acting_principal_of(&tenant, office).await.unwrap().unwrap();
        assert!(acting.allows("auth.users.read"), "dải IP không cản việc chạy ngầm");
    })
    .await
    .unwrap();
}
