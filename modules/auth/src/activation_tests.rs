//! Nâng quyền đúng lúc và tài khoản khẩn cấp (bước 54 P6), qua REST với module `auth` thật, trên cả SQLite và
//! Postgres: role đủ điều kiện chỉ có hiệu lực khi kích hoạt; role cần duyệt chờ người KHÁC duyệt; hết hạn thì mất
//! quyền; không ai tự biến role đủ điều kiện của mình thành role thường; tài khoản khẩn cấp đăng nhập thì có event.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::api::{Accounts, NewAccount};
use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::role::activation::ActivationRow;

/// Chạy hết event và job đang chờ.
async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..10 {
        let events = dispatcher.run_once().await.unwrap();
        if worker.run_once().await.unwrap() + events == 0 {
            break;
        }
    }
}

/// Quản trị viên `root@example.com`, role `reader` (`auth.users.read`) kích hoạt được tối đa 60 phút, và `ada` đủ
/// điều kiện cho nó ở nút gốc. Trả (bearer quản trị, bearer ada, id role).
async fn eligible_ada(
    app: &TestApp,
    services: &crate::testing::Services,
    requires_approval: bool,
) -> (String, String, String) {
    let tenant = &services.tenant;
    let root = NewAccount {
        email: "root@example.com".to_owned(),
        name: "Root".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: true,
    };
    Accounts::create(services.users.as_ref(), tenant, root).await.unwrap();
    let admin = bearer(app, "root@example.com", PASSWORD).await;
    let body = json!({"name": "reader", "permissions": ["auth.users.read"]});
    let (status, _, role) = call(app, "POST", "/roles", Some(&admin), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{role}");
    let role_id = role["data"]["id"].as_str().unwrap().to_owned();
    let path = format!("/roles/{role_id}/activation");
    let body = json!({"max_minutes": 60, "requires_approval": requires_approval});
    let (status, _, rule) = call(app, "PUT", &path, Some(&admin), Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    let ada = services.users.find_by_email(tenant, "ada@example.com").await.unwrap().unwrap();
    let memberships = json!({"memberships": [{
        "org_id": tenant.id().as_uuid(),
        "role_ids": [role_id],
        "eligible_role_ids": [role_id],
    }]});
    let path = format!("/users/{}/memberships", ada.id);
    let (status, _, saved) = call(app, "PUT", &path, Some(&admin), Some(memberships)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["data"][0]["eligible_role_ids"], json!([role_id]));
    let ada = bearer(app, "ada@example.com", PASSWORD).await;
    (admin, ada, role_id)
}

fn activation(
    role_id: &str,
    tenant: &autoxide_kernel::tenancy::TenantContext,
    minutes: i64,
) -> Value {
    json!({
        "role_id": role_id,
        "org_id": tenant.id().as_uuid(),
        "reason": "Check who signed up this week",
        "minutes": minutes,
    })
}

#[tokio::test]
async fn kich_hoat_role_du_dieu_kien_roi_ket_thuc() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, false).await;
        // Đủ điều kiện nhưng chưa kích hoạt: không có quyền.
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Quá trần và lý do ngắn: một lần báo cả hai.
        let bad = json!({"role_id": role_id, "org_id": tenant.id().as_uuid(), "reason": "now", "minutes": 61});
        let (status, _, refused) = call(&app, "POST", "/me/role-activations", Some(&ada), Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["errors"].as_array().unwrap().len(), 2, "{refused}");

        let (status, headers, active) =
            call(&app, "POST", "/me/role-activations", Some(&ada), Some(activation(&role_id, &tenant, 30))).await;
        assert_eq!(status, StatusCode::CREATED, "{active}");
        assert_eq!(active["data"]["status"], "active");
        assert!(headers["location"].ends_with(active["data"]["id"].as_str().unwrap()));
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::OK);
        // Quyền tạm mang hạn của lần kích hoạt: chia sẻ bản ghi cho chính mình không sống lâu hơn nó.
        let ada_id = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let (_, principal) = services.roles.user_principal(&tenant, ada_id).await.unwrap().unwrap();
        let snapshot = serde_json::to_value(principal.snapshot()).unwrap();
        assert_eq!(
            snapshot["sharing"]["temporary_until"],
            serde_json::to_value(&active["data"]["expires_at"]).unwrap(),
            "{snapshot}"
        );
        // Đang chạy thì không kích hoạt lần nữa.
        let (status, _, again) =
            call(&app, "POST", "/me/role-activations", Some(&ada), Some(activation(&role_id, &tenant, 30))).await;
        assert_eq!((status, again["code"].as_str()), (StatusCode::CONFLICT, Some("auth.role_activation_exists")));

        // Hết hạn: mất quyền ngay; job quét ghi `expired`.
        let id: uuid::Uuid = active["data"]["id"].as_str().unwrap().parse().unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<ActivationRow>()
            .set(ActivationRow::EXPIRES_AT, Some(Timestamp::now() - Duration::from_mins(1)))
            .filter(ActivationRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let sweep = crate::role::activation::ActivationSweep {
            roles: services.roles.clone(),
            tenants: app.tenant_directory(&crate::testing::manifest()),
        };
        let job = autoxide_kernel::job::JobContext::for_database(
            app.database().clone(),
            crate::role::activation::SWEEP,
            Value::Null,
            1,
        )
        .declared_by(&crate::testing::manifest());
        autoxide_kernel::job::JobHandler::run(&sweep, &job).await.unwrap();
        let path = format!("/me/role-activations/{id}");
        let (_, _, seen) = call(&app, "GET", &path, Some(&ada), None).await;
        assert_eq!(seen["data"]["status"], "expired", "{seen}");

        // Kích hoạt lại rồi tự kết thúc sớm.
        let (status, _, active) =
            call(&app, "POST", "/me/role-activations", Some(&ada), Some(activation(&role_id, &tenant, 10))).await;
        assert_eq!(status, StatusCode::CREATED, "{active}");
        let path = format!("/me/role-activations/{}", active["data"]["id"].as_str().unwrap());
        let (status, _, ended) = call(&app, "DELETE", &path, Some(&ada), None).await;
        assert_eq!((status, ended["data"]["status"].as_str()), (StatusCode::OK, Some("ended")));
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (_, _, mine) = call(&app, "GET", "/me/role-activations", Some(&ada), None).await;
        assert_eq!(mine["data"].as_array().unwrap().len(), 2, "{mine}");
        // Quản trị xem danh sách của cả tenant: hai lần kích hoạt của Ada, và ai làm việc ở đâu với role gì.
        let (status, _, all) = call(&app, "GET", "/role-activations", Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{all}");
        assert_eq!(all["data"].as_array().unwrap().len(), 2, "{all}");
        let (status, _, members) = call(&app, "GET", "/memberships", Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{members}");
        assert!(!members["data"].as_array().unwrap().is_empty(), "{members}");
        let (status, _, counts) = call(&app, "GET", "/memberships/counts", Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{counts}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn role_can_duyet_cho_nguoi_khac_duyet() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, true).await;
        let (status, _, pending) = call(
            &app,
            "POST",
            "/me/role-activations",
            Some(&ada),
            Some(activation(&role_id, &tenant, 30)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{pending}");
        assert_eq!(pending["data"]["status"], "pending");
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "chờ duyệt thì chưa có quyền");
        let approval = pending["data"]["approval_id"].as_str().unwrap().to_owned();
        let approve = format!("/api/v1/kernel/approvals/{approval}/approve");
        // Quản trị viên duyệt (có `auth.roles.manage`, vừa đăng nhập).
        let answer = app.post(&approve).header("authorization", &admin).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        settle(&app).await;
        let path = format!("/me/role-activations/{}", pending["data"]["id"].as_str().unwrap());
        let (_, _, active) = call(&app, "GET", &path, Some(&ada), None).await;
        assert_eq!(active["data"]["status"], "active", "{active}");
        assert!(active["data"]["decided_by"].is_string());
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_xin_khong_tu_duyet_va_khong_tu_bo_du_dieu_kien() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, _ada, _reader) = eligible_ada(&app, &services, true).await;
        // Ada còn giữ (thường trực) role `manager` có `auth.roles.manage`, và đủ điều kiện cho `reader`.
        let body = json!({"name": "manager", "permissions": ["auth.roles.manage", "auth.roles.read", "auth.users.read"]});
        let (status, _, manager) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{manager}");
        let path = format!("/roles/{}/activation", manager["data"]["id"].as_str().unwrap());
        let (status, _, _) =
            call(&app, "PUT", &path, Some(&admin), Some(json!({"max_minutes": 60, "requires_approval": true}))).await;
        assert_eq!(status, StatusCode::OK);
        let ada_user = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        let unit = tenant.id().as_uuid();
        let path = format!("/users/{}/memberships", ada_user.id);
        let both = json!({"memberships": [{"org_id": unit, "role_ids": [manager["data"]["id"]], "eligible_role_ids": [manager["data"]["id"]]}]});
        let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(both)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let ada = bearer(&app, "ada@example.com", PASSWORD).await;
        let (status, _, pending) = call(
            &app,
            "POST",
            "/me/role-activations",
            Some(&ada),
            Some(json!({"role_id": manager["data"]["id"], "org_id": unit, "reason": "Fix a broken role", "minutes": 30})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{pending}");
        // Người xin không tự duyệt (và không thấy nó là việc của mình để duyệt).
        let approve = format!("/api/v1/kernel/approvals/{}/approve", pending["data"]["approval_id"].as_str().unwrap());
        let answer = app.post(&approve).header("authorization", &ada).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN, "{}", answer.json());
        assert_eq!(answer.json()["code"], "kernel.approval_self");
        // Quản trị viên duyệt; khi đó ada có `auth.roles.manage` nhưng không tự biến nó thành role thường.
        let answer = app.post(&approve).header("authorization", &admin).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        settle(&app).await;
        let permanent = json!({"memberships": [{"org_id": unit, "role_ids": [manager["data"]["id"]]}]});
        let (status, _, refused) = call(&app, "PUT", &path, Some(&ada), Some(permanent)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.own_eligible_role")),
            "{refused}"
        );
        // Đường cũ `PUT /users/{id}/roles` giữ cờ đủ điều kiện của role ở nút gốc.
        let roles = json!({"role_ids": [manager["data"]["id"]]});
        let (status, _, _) =
            call(&app, "PUT", &format!("/users/{}/roles", ada_user.id), Some(&admin), Some(roles)).await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, listed) = call(&app, "GET", &path, Some(&admin), None).await;
        assert_eq!(listed["data"][0]["eligible_role_ids"], json!([manager["data"]["id"]]), "{listed}");
        // Role không có luật kích hoạt thì không đặt đủ điều kiện được.
        let other = json!({"name": "plain", "permissions": ["auth.roles.read"]});
        let (_, _, plain) = call(&app, "POST", "/roles", Some(&admin), Some(other)).await;
        let bad = json!({"memberships": [{"org_id": unit, "role_ids": [plain["data"]["id"]], "eligible_role_ids": [plain["data"]["id"]]}]});
        let (status, _, refused) = call(&app, "PUT", &path, Some(&admin), Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tai_khoan_khan_cap_dang_nhap_co_event() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, _ada, _) = eligible_ada(&app, &services, false).await;
        // Quản trị viên (giữ `admin` thường trực) đặt được luật kích hoạt cho chính role `admin`.
        let (_, _, roles) = call(&app, "GET", "/roles", Some(&admin), None).await;
        let admin_role = roles["data"].as_array().unwrap().iter().find(|role| role["name"] == "admin").unwrap()["id"].as_str().unwrap().to_owned();
        let rule = format!("/roles/{admin_role}/activation");
        let (status, _, saved) = call(&app, "PUT", &rule, Some(&admin), Some(json!({"max_minutes": 60, "requires_approval": true}))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let ada = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        // Ada không giữ role `admin`: không đánh dấu được.
        let (status, _, refused) =
            call(&app, "PUT", &format!("/users/{}/emergency", ada.id), Some(&admin), None).await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::CONFLICT, Some("auth.emergency_needs_admin")));
        let glass = NewAccount {
            email: "glass@example.com".to_owned(),
            name: "Break glass".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let glass = Accounts::create(services.users.as_ref(), &tenant, glass).await.unwrap();
        let path = format!("/users/{}/emergency", glass.id);
        let (status, _, _) = call(&app, "PUT", &path, Some(&admin), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, _, listed) = call(&app, "GET", "/emergency-accounts", Some(&admin), None).await;
        assert_eq!(listed["data"][0]["user_id"], json!(glass.id), "{listed}");
        bearer(&app, "glass@example.com", PASSWORD).await;
        bearer(&app, "root@example.com", PASSWORD).await;
        let rows: Vec<(String,)> = tenant
            .db()
            .read()
            .sql("SELECT name FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.emergency_sign_in'")
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "chỉ lần đăng nhập của tài khoản khẩn cấp");
        // Đọc luật, bỏ đánh dấu khẩn cấp, rồi xoá luật: sau cùng luật không còn và danh sách khẩn cấp trống.
        let (status, _, read) = call(&app, "GET", &rule, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert_eq!(read["data"]["max_minutes"], json!(60), "{read}");
        let (status, _, _) = call(&app, "DELETE", &path, Some(&admin), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, _, listed) = call(&app, "GET", "/emergency-accounts", Some(&admin), None).await;
        assert_eq!(listed["data"], json!([]), "{listed}");
        let (status, _, _) = call(&app, "DELETE", &rule, Some(&admin), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, gone) = call(&app, "GET", &rule, Some(&admin), None).await;
        assert_eq!(
            (status, gone["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("auth.role_activation_rule_not_found")),
            "{gone}"
        );
    })
    .await
    .unwrap();
}

/// Người chỉ đủ điều kiện cho một role vẫn được tính là có role đó khi người khác tác động lên tài khoản của họ: người
/// quyền thấp hơn không khoá / chiếm được tài khoản ấy rồi tự kích hoạt (leo thang). Và người đang giữ role đủ điều
/// kiện không tự cấp role nào cho mình (biến lần kích hoạt có hạn thành vĩnh viễn).
#[tokio::test]
async fn role_du_dieu_kien_tinh_khi_so_bao_trum_va_khong_tu_cap() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, reader) = eligible_ada(&app, &services, false).await;
        let ada_user = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        // Người hỗ trợ chỉ có `auth.users.manage`: không khoá được ada (ada tiềm năng có `auth.users.read`).
        let body = json!({"name": "helpdesk", "permissions": ["auth.users.manage"]});
        let (status, _, helpdesk) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{helpdesk}");
        let input = crate::user::NewUser {
            email: "help@example.com".to_owned(),
            name: "Help".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let help = services
            .users
            .create(&tenant, autoxide_kernel::event::Actor::system(), input)
            .await
            .unwrap();
        let roles = json!({"role_ids": [helpdesk["data"]["id"]]});
        let (status, _, _) =
            call(&app, "PUT", &format!("/users/{}/roles", help.id), Some(&admin), Some(roles)).await;
        assert_eq!(status, StatusCode::OK);
        let help = bearer(&app, "help@example.com", PASSWORD).await;
        let path = format!("/users/{}", ada_user.id);
        let (status, _, refused) =
            call(&app, "PATCH", &path, Some(&help), Some(json!({"disabled": true}))).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.target_has_more_permissions")),
            "{refused}"
        );

        // Ada đủ điều kiện cho `manager` (có `auth.roles.manage`), kích hoạt rồi thử tự cấp thêm role thường.
        let body = json!({"name": "manager", "permissions": ["auth.roles.manage", "auth.roles.read", "auth.users.read"]});
        let (_, _, manager) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        let rule = format!("/roles/{}/activation", manager["data"]["id"].as_str().unwrap());
        call(&app, "PUT", &rule, Some(&admin), Some(json!({"max_minutes": 60}))).await;
        let unit = tenant.id().as_uuid();
        let memberships = format!("/users/{}/memberships", ada_user.id);
        let eligible = json!({"memberships": [{"org_id": unit, "role_ids": [manager["data"]["id"], reader], "eligible_role_ids": [manager["data"]["id"], reader]}]});
        let (status, _, saved) = call(&app, "PUT", &memberships, Some(&admin), Some(eligible)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let body = json!({"role_id": manager["data"]["id"], "org_id": unit, "reason": "Fix a broken role", "minutes": 30});
        let (status, _, _) = call(&app, "POST", "/me/role-activations", Some(&ada), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED);
        let plain = json!({"name": "plain", "permissions": ["auth.roles.read"]});
        let (_, _, plain) = call(&app, "POST", "/roles", Some(&admin), Some(plain)).await;
        let roles = json!({"role_ids": [manager["data"]["id"], reader, plain["data"]["id"]]});
        let (status, _, refused) =
            call(&app, "PUT", &format!("/users/{}/roles", ada_user.id), Some(&ada), Some(roles)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.own_conditions")),
            "{refused}"
        );
        // Không đổi được luật kích hoạt của role chính mình giữ.
        let (status, _, refused) =
            call(&app, "PUT", &rule, Some(&ada), Some(json!({"max_minutes": 1440}))).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.own_eligible_role")),
            "{refused}"
        );
    })
    .await
    .unwrap();
}

/// Người duyệt phải cấp được đúng role đó: người có `auth.roles.manage` mà thiếu permission của role duyệt thì lần
/// kích hoạt bị từ chối (`approver_out_of_scope`), không có hiệu lực.
#[tokio::test]
async fn nguoi_duyet_ngoai_pham_vi_thi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, true).await;
        let body = json!({"name": "lead", "permissions": ["auth.roles.manage"]});
        let (_, _, lead_role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        let input = crate::user::NewUser {
            email: "lead@example.com".to_owned(),
            name: "Lead".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let lead = services
            .users
            .create(&tenant, autoxide_kernel::event::Actor::system(), input)
            .await
            .unwrap();
        let roles = json!({"role_ids": [lead_role["data"]["id"]]});
        let (status, _, _) =
            call(&app, "PUT", &format!("/users/{}/roles", lead.id), Some(&admin), Some(roles))
                .await;
        assert_eq!(status, StatusCode::OK);
        let lead = bearer(&app, "lead@example.com", PASSWORD).await;
        let (status, _, pending) = call(
            &app,
            "POST",
            "/me/role-activations",
            Some(&ada),
            Some(activation(&role_id, &tenant, 30)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{pending}");
        let approve = format!(
            "/api/v1/kernel/approvals/{}/approve",
            pending["data"]["approval_id"].as_str().unwrap()
        );
        let answer = app.post(&approve).header("authorization", &lead).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        settle(&app).await;
        let path = format!("/me/role-activations/{}", pending["data"]["id"].as_str().unwrap());
        let (_, _, seen) = call(&app, "GET", &path, Some(&ada), None).await;
        assert_eq!(seen["data"]["status"], "rejected", "{seen}");
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Người đang giữ role đủ điều kiện không sửa role thường trực mình giữ (thêm quyền để giữ lại sau khi hết hạn); hai
/// lần kích hoạt cùng lúc chỉ một lần thành (khoá dòng người dùng), trên cả SQLite và Postgres.
#[tokio::test]
async fn khong_sua_role_minh_giu_va_kich_hoat_dong_thoi() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, reader) = eligible_ada(&app, &services, false).await;
        let ada_user = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
        let unit = tenant.id().as_uuid();
        // Ada giữ thường trực `staff` (có `auth.roles.manage`) và đủ điều kiện cho `reader`.
        let body = json!({"name": "staff", "permissions": ["auth.roles.manage", "auth.roles.read"]});
        let (_, _, staff) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        let memberships = format!("/users/{}/memberships", ada_user.id);
        let both = json!({"memberships": [{"org_id": unit, "role_ids": [staff["data"]["id"], reader], "eligible_role_ids": [reader]}]});
        let (status, _, saved) = call(&app, "PUT", &memberships, Some(&admin), Some(both)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let ada = {
            let _ = ada;
            bearer(&app, "ada@example.com", PASSWORD).await
        };
        // Hai lần kích hoạt cùng lúc: đúng một lần thành.
        let one = call(&app, "POST", "/me/role-activations", Some(&ada), Some(activation(&reader, &tenant, 30)));
        let two = call(&app, "POST", "/me/role-activations", Some(&ada), Some(activation(&reader, &tenant, 30)));
        let ((first, _, _), (second, _, _)) = tokio::join!(one, two);
        let mut statuses = [first, second];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::CREATED, StatusCode::CONFLICT]);
        // Đang kích hoạt `reader` (có `auth.users.read`): không thêm được nó vào `staff` để giữ mãi.
        let path = format!("/roles/{}", staff["data"]["id"].as_str().unwrap());
        let wider = json!({"name": "staff", "permissions": ["auth.roles.manage", "auth.roles.read", "auth.users.read"]});
        let (status, _, refused) = call(&app, "PUT", &path, Some(&ada), Some(wider)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("auth.own_conditions")),
            "{refused}"
        );
    })
    .await
    .unwrap();
}

/// Cặp quyền xung đột do module khai (bước 54 P7): lưu role giữ cả hai thì vẫn lưu, câu trả lời cảnh báo.
#[tokio::test]
async fn luu_role_co_cap_quyen_xung_dot_thi_canh_bao() {
    use autoxide_kernel::access::Permission;
    use autoxide_kernel::module::{Manifest, Module};
    use autoxide_kernel::unstable::access::PermissionConflict;
    const SUPPLIERS: Permission =
        Permission::new("buying.suppliers", "Create suppliers for buying.");
    const PAY: Permission =
        Permission::new("buying.pay", "Approve payments to suppliers for buying.");
    struct Buying;
    impl Module for Buying {
        fn manifest(&self) -> Manifest {
            Manifest::new("buying", "")
                .permissions([SUPPLIERS, PAY])
                .conflicts([PermissionConflict::new(&SUPPLIERS, &PAY, "Fake suppliers.")])
                .translation("vi", r#"{"text:Fake suppliers.": "Nhà cung cấp giả."}"#)
        }
    }
    TestDatabase::run(async |test| {
        let (app, services) =
            crate::http::test_support::app_built(test, false, |builder| builder.module(Buying))
                .await;
        let root = NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
        let admin = bearer(&app, "root@example.com", PASSWORD).await;
        let body = json!({"name": "buyer", "permissions": ["buying.suppliers", "buying.pay"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        assert_eq!(role["data"]["conflicts"][0]["first"], "buying.suppliers", "{role}");
        let path = format!("/roles/{}", role["data"]["id"].as_str().unwrap());
        let body = json!({"name": "buyer", "permissions": ["buying.pay"]});
        let (status, _, role) = call(&app, "PUT", &path, Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{role}");
        assert_eq!(role["data"]["conflicts"], json!([]));
        let (_, _, read) = call(&app, "GET", &path, Some(&admin), None).await;
        assert!(read["data"].get("conflicts").is_none(), "chỉ có khi lưu");
        // Lý do theo `Accept-Language` (i18n như mô tả permission).
        let body = json!({"name": "buyer2", "permissions": ["buying.suppliers", "buying.pay"]});
        let headers = [("authorization", admin.as_str()), ("accept-language", "vi")];
        let (status, _, saved) =
            crate::http::test_support::call_with(&app, "POST", "/roles", &headers, Some(body))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{saved}");
        assert_eq!(saved["data"]["conflicts"][0]["reason"], "Nhà cung cấp giả.", "{saved}");
        // Role cấm một bên của cặp: không cảnh báo (cấm thắng mọi role, người giữ không có đủ hai).
        let body =
            json!({"name": "payer", "permissions": ["buying.pay"], "denies": ["buying.suppliers"]});
        let (status, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        assert_eq!(role["data"]["conflicts"], json!([]), "{role}");
    })
    .await
    .unwrap();
}

/// Lần kích hoạt không sống lâu hơn thứ cho phép nó (rủi ro 2a của bước 54): gỡ membership đủ điều kiện thì lần đang
/// chạy kết thúc (`ended`) và thêm lại membership không làm nó sống lại; bỏ luật kích hoạt của role cũng vậy; huỷ lần
/// đang chờ duyệt thì yêu cầu duyệt của kernel không còn duyệt được.
#[tokio::test]
async fn ket_thuc_kich_hoat_khi_go_membership_bo_luat_hay_huy() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, false).await;
        let ada_id =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let start = async |ada: &str| {
            let (status, _, active) = call(
                &app,
                "POST",
                "/me/role-activations",
                Some(ada),
                Some(activation(&role_id, &tenant, 30)),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{active}");
            active["data"]["id"].as_str().unwrap().to_owned()
        };
        let status_of = async |id: &str| {
            let (_, _, seen) =
                call(&app, "GET", &format!("/me/role-activations/{id}"), Some(&ada), None).await;
            seen["data"]["status"].as_str().unwrap_or_default().to_owned()
        };
        let memberships = |eligible: bool| {
            let roles = if eligible { json!([role_id]) } else { json!([]) };
            json!({"memberships": [{
                "org_id": tenant.id().as_uuid(),
                "role_ids": roles,
                "eligible_role_ids": roles,
            }]})
        };
        let members = format!("/users/{ada_id}/memberships");

        // Gỡ membership: kết thúc; thêm lại trong hạn: không sống lại.
        let first = start(&ada).await;
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(false))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(status_of(&first).await, "ended");
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(true))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(status_of(&first).await, "ended");
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "no revived activation");

        // Bỏ luật kích hoạt: lần đang chạy kết thúc ngay.
        let second = start(&ada).await;
        let rule = format!("/roles/{role_id}/activation");
        let (status, _, removed) = call(&app, "DELETE", &rule, Some(&admin), None).await;
        assert!(status.is_success(), "{status}: {removed}");
        assert_eq!(status_of(&second).await, "ended");

        // Huỷ lần đang chờ duyệt: yêu cầu duyệt của kernel không duyệt được nữa.
        let body = json!({"max_minutes": 60, "requires_approval": true});
        let (status, _, saved) = call(&app, "PUT", &rule, Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let (status, _, pending) = call(
            &app,
            "POST",
            "/me/role-activations",
            Some(&ada),
            Some(activation(&role_id, &tenant, 30)),
        )
        .await;
        assert_eq!(
            (status, pending["data"]["status"].as_str()),
            (StatusCode::CREATED, Some("pending")),
            "{pending}"
        );
        let id = pending["data"]["id"].as_str().unwrap();
        let (status, _, cancelled) =
            call(&app, "DELETE", &format!("/me/role-activations/{id}"), Some(&ada), None).await;
        assert_eq!(
            (status, cancelled["data"]["status"].as_str()),
            (StatusCode::OK, Some("cancelled"))
        );
        let approve = format!(
            "/api/v1/kernel/approvals/{}/approve",
            pending["data"]["approval_id"].as_str().unwrap()
        );
        let answer = app.post(&approve).header("authorization", &admin).send().await.unwrap();
        assert!(!answer.status_code().is_success(), "{}", answer.json());
    })
    .await
    .unwrap();
}

/// Kích hoạt và bỏ luật kích hoạt chạy cùng lúc (kiểm độc lập bước 54): luật đọc lại trong transaction có khoá, nên
/// sau cả hai không bao giờ còn lần kích hoạt sống — hoặc kích hoạt bị từ chối, hoặc lệnh bỏ luật kết thúc nó.
#[tokio::test]
async fn kich_hoat_va_bo_luat_dong_thoi_khong_de_lai_lan_song() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, false).await;
        let rule = format!("/roles/{role_id}/activation");
        for round in 0..4 {
            if round > 0 {
                let body = json!({"max_minutes": 60, "requires_approval": false});
                let (status, _, saved) = call(&app, "PUT", &rule, Some(&admin), Some(body)).await;
                assert_eq!(status, StatusCode::OK, "{saved}");
            }
            let body = activation(&role_id, &tenant, 30);
            let (activated, removed) = tokio::join!(
                Box::pin(call(&app, "POST", "/me/role-activations", Some(&ada), Some(body))),
                Box::pin(call(&app, "DELETE", &rule, Some(&admin), None)),
            );
            assert!(removed.0.is_success(), "{round}: {}", removed.2);
            assert!(
                [StatusCode::CREATED, StatusCode::UNPROCESSABLE_ENTITY].contains(&activated.0),
                "{round}: {}",
                activated.2
            );
            let (_, _, mine) = call(&app, "GET", "/me/role-activations", Some(&ada), None).await;
            let live: Vec<&Value> = mine["data"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["status"] == "active" || row["status"] == "pending")
                .collect();
            assert!(live.is_empty(), "{round}: {mine}");
            let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{round}");
        }
    })
    .await
    .unwrap();
}

/// Xoá tài khoản đang chờ duyệt kích hoạt role (kiểm độc lập bước 54): lần kích hoạt kết thúc cùng tài khoản, yêu cầu
/// duyệt của kernel không còn duyệt được.
#[tokio::test]
async fn xoa_tai_khoan_rut_yeu_cau_kich_hoat_dang_cho() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, true).await;
        let ada_id =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let (status, _, pending) = call(
            &app,
            "POST",
            "/me/role-activations",
            Some(&ada),
            Some(activation(&role_id, &tenant, 30)),
        )
        .await;
        assert_eq!(
            (status, pending["data"]["status"].as_str()),
            (StatusCode::CREATED, Some("pending")),
            "{pending}"
        );
        let (status, _, deleted) =
            call(&app, "DELETE", &format!("/users/{ada_id}"), Some(&admin), None).await;
        assert!(status.is_success(), "{status}: {deleted}");
        let id: uuid::Uuid = pending["data"]["id"].as_str().unwrap().parse().unwrap();
        let row = tenant
            .db()
            .read()
            .find::<ActivationRow>()
            .filter(ActivationRow::ID.eq(id))
            .one()
            .await
            .unwrap();
        assert_eq!(row.unwrap().status, "cancelled");
        let approve = format!(
            "/api/v1/kernel/approvals/{}/approve",
            pending["data"]["approval_id"].as_str().unwrap()
        );
        let answer = app.post(&approve).header("authorization", &admin).send().await.unwrap();
        assert!(!answer.status_code().is_success(), "{}", answer.json());
    })
    .await
    .unwrap();
}

/// Người duyệt kích hoạt được xét theo quyền LÚC BẤM DUYỆT (rủi ro 2a): quyền của họ từ membership có điều kiện IP
/// chỉ tính khi bấm duyệt từ dải cho phép — duyệt từ ngoài dải thì lần kích hoạt bị từ chối (`approver_out_of_scope`),
/// dù sau đó dựng lại quyền ngoài request (không biết địa chỉ) sẽ coi điều kiện là thoả.
#[tokio::test]
async fn nguoi_duyet_xet_theo_quyen_luc_bam_duyet() {
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
    TestDatabase::run(async |test| {
        let (app, services) = crate::http::test_support::app_built(test, false, |builder| {
            builder
                .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
                .setting("AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT", "1")
        })
        .await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, true).await;
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        let branch = OrgId::from_uuid(uuid::Uuid::now_v7());
        OrgTree::insert(&write, DEFAULT_TENANT, branch, root, 8).await.unwrap();
        write.commit().await.unwrap();
        // Lead: `auth.roles.manage` (ở nhánh, không điều kiện) — đủ để kernel cho quyết; `auth.users.read` (quyền của role
        // được xin) chỉ từ một membership ở gốc có điều kiện IP.
        let body = json!({"name": "lead", "permissions": ["auth.roles.manage"]});
        let (_, _, lead_role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        let body = json!({"name": "office_reader", "permissions": ["auth.users.read"]});
        let (_, _, office) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
        let input = crate::user::NewUser {
            email: "lead@example.com".to_owned(),
            name: "Lead".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let lead = services
            .users
            .create(&tenant, autoxide_kernel::event::Actor::system(), input)
            .await
            .unwrap();
        let memberships = json!({"memberships": [
            {"org_id": branch.as_uuid(), "role_ids": [lead_role["data"]["id"]]},
            {"org_id": root.as_uuid(), "role_ids": [office["data"]["id"]],
             "conditions": {"allowed_ips": ["203.0.113.0/24"]}},
        ]});
        let path = format!("/users/{}/memberships", lead.id);
        let (status, _, saved) = call(&app, "PUT", &path, Some(&admin), Some(memberships)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let lead = bearer(&app, "lead@example.com", PASSWORD).await;
        let decide_from = async |ip: &str| {
            let (status, _, pending) = call(
                &app,
                "POST",
                "/me/role-activations",
                Some(&ada),
                Some(activation(&role_id, &tenant, 30)),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{pending}");
            let approve = format!(
                "/api/v1/kernel/approvals/{}/approve",
                pending["data"]["approval_id"].as_str().unwrap()
            );
            let answer = app
                .post(&approve)
                .header("authorization", &lead)
                .header("x-forwarded-for", ip)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
            settle(&app).await;
            let path = format!("/me/role-activations/{}", pending["data"]["id"].as_str().unwrap());
            let (_, _, seen) = call(&app, "GET", &path, Some(&ada), None).await;
            seen["data"].clone()
        };
        let outside = decide_from("198.51.100.1").await;
        assert_eq!(outside["status"], "rejected", "ngoài dải: không có quyền của role: {outside}");
        let inside = decide_from("203.0.113.9").await;
        assert_eq!(inside["status"], "active", "trong dải: cấp được role: {inside}");
    })
    .await
    .unwrap();
}
