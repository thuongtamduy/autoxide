//! Rào quyền tối đa cho khách con, qua REST với module
//! `auth` thật trên ba khách ông – cha – cháu (cả SQLite và Postgres).

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::user::NewUser;

pub(crate) const PASSWORD: &str = "correct horse battery staple";

pub(crate) async fn admin_of(
    services: &crate::testing::Services,
    app: &TestApp,
    tenant: &TenantContext,
    slug: &str,
) -> String {
    let email = format!("boss@{slug}.example");
    let input =
        NewUser { email: email.clone(), name: email.clone(), password: Some(PASSWORD.to_owned()) };
    let id = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
    let write = tenant.db().begin_write().await.unwrap();
    crate::role::grant_admin(&write, tenant, id).await.unwrap();
    write.commit().await.unwrap();
    crate::testing::admin_without_mfa(tenant).await;
    let response = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", slug)
        .json(json!({"email": email, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.json());
    response.json()["data"]["access_token"].as_str().unwrap().to_owned()
}

pub(crate) async fn call(
    app: &TestApp,
    method: &str,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/auth{path}")).token(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    (status, if response.body().is_empty() { Value::Null } else { response.json() })
}

#[tokio::test]
async fn rao_khach_con_chan_ca_admin_va_khach_chau() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("grandpa")
            .tenant("parent")
            .tenant("child")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let grandpa = app.tenant("grandpa").await.unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        // Cây khách: grandpa → parent → child (bảng khách của kernel ở database điều khiển).
        let control = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        for (up, down) in [(&grandpa, &parent), (&parent, &child)] {
            control
                .sql("UPDATE kernel_tenants SET parent_id = :up, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :up_path) || :own WHERE id = :down")
                .bind("up", up.id().as_uuid())
                .bind("up_path", up.id().as_uuid())
                .bind("own", down.id().as_uuid().simple().to_string())
                .bind("down", down.id().as_uuid())
                .execute()
                .await
                .unwrap();
        }
        control.commit().await.unwrap();
        let old = admin_of(&services, &app, &grandpa, "grandpa").await;
        let mid = admin_of(&services, &app, &parent, "parent").await;
        let young = admin_of(&services, &app, &child, "child").await;
        let rail = |tenant: &TenantContext| format!("/guardrails/{}", tenant.id().as_uuid());

        // Chưa có rào: admin của khách cháu làm được mọi việc.
        let (status, _) = call(&app, "GET", "/users", &young, None).await;
        assert_eq!(status, StatusCode::OK);

        // Ông rào cha: cháu cũng bị rào, kể cả admin.
        let body = json!({"max_permissions": ["auth.roles.read", "auth.users.read"]});
        let (status, set) = call(&app, "PUT", &rail(&parent), &old, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        assert_eq!(set["data"]["max_permissions"], json!(["auth.roles.read", "auth.users.read"]));
        let (status, _) = call(&app, "GET", "/roles", &young, None).await;
        assert_eq!(status, StatusCode::OK);
        let role = json!({"name": "extra", "permissions": []});
        let (status, refused) = call(&app, "POST", "/roles", &young, Some(role)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "permission_denied");
        assert_eq!(refused["reason"], "outside_guardrail");

        // Cha rào thêm cháu: các rào giao nhau; cha không nới được rào của ông.
        let narrow = json!({"max_permissions": ["auth.roles.read", "auth.roles.manage"]});
        let (status, _) = call(&app, "PUT", &rail(&child), &mid, Some(narrow)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "admin của cha cũng bị rào của ông: thiếu quyền đặt rào");
        // Ông cho cha quyền đặt rào, rồi cha rào cháu.
        let body = json!({"max_permissions": ["auth.roles.read", "auth.users.read", "auth.guardrails.manage"]});
        let (status, _) = call(&app, "PUT", &rail(&parent), &old, Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        let narrow = json!({"max_permissions": ["auth.roles.read", "auth.roles.manage"]});
        let (status, set) = call(&app, "PUT", &rail(&child), &mid, Some(narrow)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let (status, _) = call(&app, "GET", "/roles", &young, None).await;
        assert_eq!(status, StatusCode::OK, "cả hai rào cho phép");
        let (status, users) = call(&app, "GET", "/users", &young, None).await;
        assert_eq!((status, users["reason"].as_str()), (StatusCode::FORBIDDEN, Some("outside_guardrail")));
        let role = json!({"name": "extra", "permissions": []});
        let (status, _) = call(&app, "POST", "/roles", &young, Some(role)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "cha cho `auth.roles.manage` nhưng ông không cho");

        // Cháu xem rào đang áp cho mình.
        let (status, applied) = call(&app, "GET", "/guardrails/applied", &young, None).await;
        assert_eq!(status, StatusCode::OK, "{applied}");
        assert_eq!(applied["data"]["max_permissions"], json!(["auth.roles.read"]));
        assert_eq!(applied["data"]["guardrails"].as_array().unwrap().len(), 2);
        let (status, mine) = call(&app, "GET", "/guardrails", &mid, None).await;
        assert_eq!(status, StatusCode::OK, "{mine}");
        assert_eq!(mine["data"].as_array().unwrap().len(), 1);

        // Không rào được khách không ở dưới mình; permission lạ bị từ chối.
        let (status, problem) =
            call(&app, "PUT", &rail(&grandpa), &mid, Some(json!({"max_permissions": []}))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some("auth.guardrail_not_a_child")));
        let (status, _) =
            call(&app, "PUT", &rail(&child), &old, Some(json!({"max_permissions": ["nope.read"]}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Gỡ rào của cha: chỉ còn rào của ông.
        let (status, _) = call(&app, "DELETE", &rail(&child), &mid, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = call(&app, "DELETE", &rail(&child), &mid, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(&app, "GET", "/users", &young, None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

// Tách khách đang bị rào (khách mới thành khách gốc, không còn cha): khách mới nhận bản sao mọi rào
// đang áp cho khách nguồn, nên không thoát rào; khách đặt rào vẫn sửa được rào đã chép.
#[tokio::test]
async fn tach_khach_dang_bi_rao_khach_moi_van_bi_rao() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("parent")
            .tenant("child")
            .tenant("spinoff")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        let spinoff = app.tenant("spinoff").await.unwrap();
        let control = app.database();
        let tree = autoxide_testkit::all_tenants(control).begin_write().await.unwrap();
        tree.sql("UPDATE kernel_tenants SET parent_id = :parent, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :parent_path) || :own WHERE id = :child")
            .bind("parent", parent.id().as_uuid())
            .bind("parent_path", parent.id().as_uuid())
            .bind("own", child.id().as_uuid().simple().to_string())
            .bind("child", child.id().as_uuid())
            .execute()
            .await
            .unwrap();
        tree.commit().await.unwrap();
        let boss = admin_of(&services, &app, &parent, "parent").await;
        let rail = |tenant: &TenantContext| format!("/guardrails/{}", tenant.id().as_uuid());
        let body = json!({"max_permissions": ["auth.roles.read"]});
        let (status, _) = call(&app, "PUT", &rail(&child), &boss, Some(body)).await;
        assert_eq!(status, StatusCode::OK);

        // Kernel ghi `kernel.relocation_started` khi tách `child` thành `spinoff` (khách gốc mới).
        let guardrails = crate::guardrail::GuardrailService::new(
            app.tenant_directory(&crate::testing::manifest()),
            autoxide_testkit::control_plane(control, "auth"),
            services.roles.catalog().clone(),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        );
        let (source, target) = (child.id().as_uuid(), spinoff.id().as_uuid());
        let rails_of = async |tenant: uuid::Uuid| -> i64 {
            let rows: Vec<(i64,)> = autoxide_testkit::all_tenants(control)
                .read()
                .sql(
                    "SELECT COUNT(*) AS n FROM auth_tenant_guardrails WHERE tenant_id = :tenant_id",
                )
                .bind("tenant_id", tenant)
                .all()
                .await
                .unwrap();
            rows[0].0
        };
        // Đường của hook bước chuyển (`SwitchHook`): ghi trên transaction kernel trao; bước chuyển lỗi (huỷ) thì
        // khách mới không có rào nào, rào của khách nguồn giữ nguyên.
        let switch = autoxide_testkit::all_tenants(control).begin_write().await.unwrap();
        guardrails.carry_on_split_in(&switch, source, target).await.unwrap();
        switch.rollback().await.unwrap();
        assert_eq!((rails_of(source).await, rails_of(target).await), (1, 0));
        // Bước chuyển thành công (commit), rồi lưới an toàn sau event chạy lại: đúng một rào, không nhân đôi.
        let switch = autoxide_testkit::all_tenants(control).begin_write().await.unwrap();
        guardrails.carry_on_split_in(&switch, source, target).await.unwrap();
        switch.commit().await.unwrap();
        guardrails.carry_on_split(source, target).await.unwrap();
        guardrails.carry_on_split(source, target).await.unwrap();
        assert_eq!((rails_of(source).await, rails_of(target).await), (1, 1));

        let young = admin_of(&services, &app, &spinoff, "spinoff").await;
        let (status, _) = call(&app, "GET", "/roles", &young, None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, refused) = call(&app, "GET", "/users", &young, None).await;
        assert_eq!(
            (status, refused["reason"].as_str()),
            (StatusCode::FORBIDDEN, Some("outside_guardrail"))
        );
        let (status, applied) = call(&app, "GET", "/guardrails/applied", &young, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            applied["data"]["guardrails"].as_array().unwrap().len(),
            1,
            "chạy lại không nhân đôi"
        );

        // Khách đặt rào không còn ở trên `spinoff` nhưng vẫn gỡ được rào của mình.
        let (status, _) = call(&app, "DELETE", &rail(&spinoff), &boss, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    })
    .await
    .unwrap();
}

/// Duyệt kích hoạt role theo cùng luật với gán role: khách cha rào khách con bỏ `auth.users.read`; admin thật của khách
/// con (quyền lâu dài toàn quyền, vẫn còn `auth.roles.manage`) duyệt được role mang `auth.users.read` — như gán thẳng
/// role đó — nhưng rào vẫn cắt quyền đó của người xin; người duyệt chỉ có quản lý role (không giữ `auth.users.read`
/// lâu dài) thì lần kích hoạt bị từ chối.
#[tokio::test]
async fn duyet_kich_hoat_role_theo_quyen_sau_rao() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("parent")
            .tenant("child")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        let control = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        control
            .sql("UPDATE kernel_tenants SET parent_id = :up, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :up_path) || :own WHERE id = :down")
            .bind("up", parent.id().as_uuid())
            .bind("up_path", parent.id().as_uuid())
            .bind("own", child.id().as_uuid().simple().to_string())
            .bind("down", child.id().as_uuid())
            .execute()
            .await
            .unwrap();
        control.commit().await.unwrap();
        let boss = admin_of(&services, &app, &parent, "parent").await;
        let young = admin_of(&services, &app, &child, "child").await;
        // Khách con: role `reader` (`auth.users.read`) đủ điều kiện cho ada, kích hoạt cần duyệt.
        let role = json!({"name": "reader", "permissions": ["auth.users.read"]});
        let (status, role) = call(&app, "POST", "/roles", &young, Some(role)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let role_id = role["data"]["id"].as_str().unwrap().to_owned();
        let rule = json!({"max_minutes": 60, "requires_approval": true});
        let path = format!("/roles/{role_id}/activation");
        let (status, rule) = call(&app, "PUT", &path, &young, Some(rule)).await;
        assert_eq!(status, StatusCode::OK, "{rule}");
        let email = "ada@child.example".to_owned();
        let input = NewUser {
            email: email.clone(),
            name: "Ada".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let ada_id = services.users.create(&child, Actor::system(), input).await.unwrap().id;
        let memberships = json!({"memberships": [{
            "org_id": child.id().as_uuid(),
            "role_ids": [role_id],
            "eligible_role_ids": [role_id],
        }]});
        let path = format!("/users/{ada_id}/memberships");
        let (status, saved) = call(&app, "PUT", &path, &young, Some(memberships)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let login = app
            .post("/api/v1/auth/login")
            .header("autoxide-tenant", "child")
            .json(json!({"email": email, "password": PASSWORD}))
            .send()
            .await
            .unwrap();
        let ada = login.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let body = json!({
            "role_id": role_id,
            "org_id": child.id().as_uuid(),
            "reason": "Check who signed up this week",
            "minutes": 30,
        });
        let (status, pending) =
            call(&app, "POST", "/me/role-activations", &ada, Some(body.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{pending}");
        // Người duyệt thứ hai không phải admin: role chỉ có quản lý role (nằm trong rào sắp đặt).
        let manager_role =
            json!({"name": "manager", "permissions": ["auth.roles.read", "auth.roles.manage"]});
        let (_, manager_role) = call(&app, "POST", "/roles", &young, Some(manager_role)).await;
        for (who, roles) in
            [("bob", json!([role_id])), ("max", json!([manager_role["data"]["id"]]))]
        {
            let input = NewUser {
                email: format!("{who}@child.example"),
                name: who.to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            let id = services.users.create(&child, Actor::system(), input).await.unwrap().id;
            let eligible = if who == "bob" { roles.clone() } else { json!([]) };
            let memberships = json!({"memberships": [{
                "org_id": child.id().as_uuid(), "role_ids": roles, "eligible_role_ids": eligible,
            }]});
            let path = format!("/users/{id}/memberships");
            let (status, saved) = call(&app, "PUT", &path, &young, Some(memberships)).await;
            assert_eq!(status, StatusCode::OK, "{saved}");
        }
        let sign_in = async |email: &str| {
            let login = app
                .post("/api/v1/auth/login")
                .header("autoxide-tenant", "child")
                .json(json!({"email": email, "password": PASSWORD}))
                .send()
                .await
                .unwrap();
            login.json()["data"]["access_token"].as_str().unwrap().to_owned()
        };
        let bob_token = sign_in("bob@child.example").await;
        let max = sign_in("max@child.example").await;
        let (status, bob_pending) =
            call(&app, "POST", "/me/role-activations", &bob_token, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{bob_pending}");

        // Khách cha rào khách con: còn quản lý role, không còn xem người dùng.
        let rail = json!({"max_permissions": ["auth.roles.read", "auth.roles.manage"]});
        let path = format!("/guardrails/{}", child.id().as_uuid());
        let (status, set) = call(&app, "PUT", &path, &boss, Some(rail)).await;
        assert_eq!(status, StatusCode::OK, "{set}");

        for (pending, approver) in [(&pending, &young), (&bob_pending, &max)] {
            let approval = pending["data"]["approval_id"].as_str().unwrap();
            let answer = app
                .post(&format!("/api/v1/kernel/approvals/{approval}/approve"))
                .token(approver)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        }
        let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
        let dispatcher = app.modules().dispatcher().unwrap();
        for _ in 0..10 {
            if dispatcher.run_once().await.unwrap() + worker.run_once().await.unwrap() == 0 {
                break;
            }
        }
        let path = format!("/me/role-activations/{}", pending["data"]["id"].as_str().unwrap());
        let (_, seen) = call(&app, "GET", &path, &ada, None).await;
        assert_eq!(seen["data"]["status"], "active", "admin thật duyệt được: {seen}");
        let (status, refused) = call(&app, "GET", "/users", &ada, None).await;
        assert_eq!(
            (status, refused["reason"].as_str()),
            (StatusCode::FORBIDDEN, Some("outside_guardrail")),
            "rào vẫn cắt quyền của người xin: {refused}"
        );
        // Người duyệt không phải admin không mở được permission ngoài rào mà chính họ không giữ lâu dài.
        let path = format!("/me/role-activations/{}", bob_pending["data"]["id"].as_str().unwrap());
        let (_, seen) = call(&app, "GET", &path, &bob_token, None).await;
        assert_eq!(seen["data"]["status"], "rejected", "{seen}");
        // Lý do ghi trong event kết thúc lần kích hoạt (audit): người duyệt không có quyền đó, không phải bị từ chối tay.
        let rows: Vec<(String,)> = child
            .db()
            .read()
            .sql("SELECT payload FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.role_activation_ended'")
            .all()
            .await
            .unwrap();
        let bob_id = bob_pending["data"]["id"].as_str().unwrap();
        let reasons: Vec<serde_json::Value> = rows
            .iter()
            .map(|(raw,)| serde_json::from_str::<Value>(raw).unwrap()["after"].clone())
            .filter(|after| after["activation_id"] == bob_id)
            .map(|after| after["reason"].clone())
            .collect();
        assert_eq!(reasons, [json!("approver_out_of_scope")], "{rows:?}");
    })
    .await
    .unwrap();
}

/// Rào của khách cha bỏ `auth.view_as` giữa một phiên "xem như" đang mở: request kế của phiên bị dừng, như khi người
/// xem mất quyền — rào áp cho mọi đường vào, kể cả lần kiểm lại người xem.
#[tokio::test]
async fn rao_bo_quyen_xem_nhu_thi_phien_dang_mo_dung() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("parent")
            .tenant("child")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        let control = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        control
            .sql("UPDATE kernel_tenants SET parent_id = :up, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :up_path) || :own WHERE id = :down")
            .bind("up", parent.id().as_uuid())
            .bind("up_path", parent.id().as_uuid())
            .bind("own", child.id().as_uuid().simple().to_string())
            .bind("down", child.id().as_uuid())
            .execute()
            .await
            .unwrap();
        control.commit().await.unwrap();
        let mid = admin_of(&services, &app, &parent, "parent").await;
        let young = admin_of(&services, &app, &child, "child").await;
        let input = NewUser {
            email: "clerk@child.example".to_owned(),
            name: "Clerk".to_owned(),
            password: None,
        };
        let clerk = services.users.create(&child, Actor::system(), input).await.unwrap().id;

        let (status, opened) =
            call(&app, "POST", "/view-as", &young, Some(json!({"target_user_id": clerk}))).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        let view = opened["data"]["token"].as_str().unwrap().to_owned();
        let (status, _) = call(&app, "GET", "/me", &view, None).await;
        assert_eq!(status, StatusCode::OK);

        let rail = format!("/guardrails/{}", child.id().as_uuid());
        let body = json!({"max_permissions": ["auth.users.read"]});
        let (status, set) = call(&app, "PUT", &rail, &mid, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let (status, ended) = call(&app, "GET", "/me", &view, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{ended}");
        assert_eq!(ended["code"], "auth.view_as_session_ended");
    })
    .await
    .unwrap();
}

/// Admin của một khách có rào vẫn uỷ quyền được role `admin` xuống khách con: phần nằm ngoài rào thì không ai trong
/// khách có, nên không phải "quyền bạn không có" (rào của khách con đã gồm rào này, phần ngoài rào không lọt sang).
#[tokio::test]
async fn admin_khach_co_rao_uy_quyen_duoc_xuong_khach_con() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("grandpa")
            .tenant("parent")
            .tenant("child")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let grandpa = app.tenant("grandpa").await.unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        let control = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        for (up, down) in [(&grandpa, &parent), (&parent, &child)] {
            control
                .sql("UPDATE kernel_tenants SET parent_id = :up, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :up_path) || :own WHERE id = :down")
                .bind("up", up.id().as_uuid())
                .bind("up_path", up.id().as_uuid())
                .bind("own", down.id().as_uuid().simple().to_string())
                .bind("down", down.id().as_uuid())
                .execute()
                .await
                .unwrap();
        }
        control.commit().await.unwrap();
        let old = admin_of(&services, &app, &grandpa, "grandpa").await;
        let mid = admin_of(&services, &app, &parent, "parent").await;
        let rail = format!("/guardrails/{}", parent.id().as_uuid());
        let body = json!({"max_permissions": ["auth.roles.read", "auth.delegations.manage", "auth.users.read"]});
        let (status, set) = call(&app, "PUT", &rail, &old, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let (status, roles) = call(&app, "GET", "/roles", &mid, None).await;
        assert_eq!(status, StatusCode::OK, "{roles}");
        let admin = roles["data"].as_array().unwrap().iter().find(|role| role["all_permissions"] == true).unwrap()["id"].clone();
        let body = json!({"child_tenant_id": child.id().as_uuid(), "role_id": admin, "reason": "Run the child shop"});
        let (status, granted) = call(&app, "POST", "/delegations", &mid, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
    })
    .await
    .unwrap();
}

/// Tool MCP của rào quyền: đặt, liệt kê, xem rào đang áp, gỡ — cùng service với REST.
#[tokio::test]
async fn tool_mcp_rao_quyen() {
    use autoxide_testkit::tool;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("parent")
            .tenant("child")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        let control = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        control
            .sql("UPDATE kernel_tenants SET parent_id = :up, path = (SELECT above.path FROM kernel_tenants above WHERE above.id = :up_path) || :own WHERE id = :down")
            .bind("up", parent.id().as_uuid())
            .bind("up_path", parent.id().as_uuid())
            .bind("own", child.id().as_uuid().simple().to_string())
            .bind("down", child.id().as_uuid())
            .execute()
            .await
            .unwrap();
        control.commit().await.unwrap();
        let mid = admin_of(&services, &app, &parent, "parent").await;
        let young = admin_of(&services, &app, &child, "child").await;
        let boss = app.mcp(&mid).await.unwrap();
        let kid = app.mcp(&young).await.unwrap();
        let child_id = child.id().as_uuid();
        let ok = |answer: autoxide_testkit::mcp::CallToolResult| {
            assert_ne!(answer.is_error, Some(true), "{answer:?}");
            answer.structured_content.unwrap()
        };

        let body = json!({"tenant_id": child_id, "max_permissions": ["auth.roles.read", "auth.users.read"]});
        let set = ok(boss.call_tool(tool("auth.set_guardrail", body)).await.unwrap());
        assert_eq!(set["data"]["max_permissions"], json!(["auth.roles.read", "auth.users.read"]), "{set}");
        let listed = ok(boss.call_tool(tool("auth.list_guardrails", json!({}))).await.unwrap());
        assert_eq!(listed["data"][0]["tenant_id"], json!(child_id), "{listed}");
        let applied = ok(kid.call_tool(tool("auth.applied_guardrails", json!({}))).await.unwrap());
        assert_eq!(applied["data"]["max_permissions"], json!(["auth.roles.read", "auth.users.read"]), "{applied}");
        // Rào có hiệu lực ngay: admin của khách con không còn sửa được role.
        let role = json!({"name": "extra", "permissions": []});
        let (status, refused) = call(&app, "POST", "/roles", &young, Some(role)).await;
        assert_eq!((status, refused["reason"].as_str()), (StatusCode::FORBIDDEN, Some("outside_guardrail")));

        // Rào của cha không cho khách con `auth.guardrails.manage`: tool đặt rào không hiện cho nó.
        let own = json!({"tenant_id": child_id, "max_permissions": []});
        let error = kid.call_tool(tool("auth.set_guardrail", own)).await.unwrap_err();
        assert!(error.to_string().contains("Unknown tool"), "{error}");

        let gone = json!({"tenant_id": child_id});
        ok(boss.call_tool(tool("auth.remove_guardrail", gone)).await.unwrap());
        let listed = ok(boss.call_tool(tool("auth.list_guardrails", json!({}))).await.unwrap());
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
        let role = json!({"name": "extra", "permissions": []});
        let (status, _) = call(&app, "POST", "/roles", &young, Some(role)).await;
        assert_eq!(status, StatusCode::CREATED);
    })
    .await
    .unwrap();
}

/// Tool `list_child_tenants` và `list_guardrails`: khách cha thấy khách con và rào nó đặt; khách ngoài cây không thấy
/// gì của nó.
#[tokio::test]
async fn tool_mcp_khach_con_va_rao_theo_cay_khach() {
    use autoxide_testkit::tool;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let mailer: Arc<dyn Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .tenant("parent")
            .child_tenant("child", "parent", false)
            .tenant("other")
            .provide::<dyn Mailer>(mailer)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        let other = app.tenant("other").await.unwrap();
        let mid = admin_of(&services, &app, &parent, "parent").await;
        let outsider = admin_of(&services, &app, &other, "other").await;
        let boss = app.mcp(&mid).await.unwrap();
        let stranger = app.mcp(&outsider).await.unwrap();
        let child_id = child.id().as_uuid();
        let ok = |answer: autoxide_testkit::mcp::CallToolResult| {
            assert_ne!(answer.is_error, Some(true), "{answer:?}");
            answer.structured_content.unwrap()
        };

        let rail = json!({"tenant_id": child_id, "max_permissions": ["auth.roles.read"]});
        ok(boss.call_tool(tool("auth.set_guardrail", rail)).await.unwrap());
        let children =
            ok(boss.call_tool(tool("auth.list_child_tenants", json!({}))).await.unwrap());
        assert_eq!(children["data"].as_array().unwrap().len(), 1, "{children}");
        assert_eq!(children["data"][0]["id"], json!(child_id), "{children}");
        assert_eq!(children["data"][0]["parent_id"], json!(parent.id().as_uuid()), "{children}");
        assert!(children["pagination"].is_object(), "{children}");
        let rails = ok(boss.call_tool(tool("auth.list_guardrails", json!({}))).await.unwrap());
        assert_eq!(rails["data"][0]["tenant_id"], json!(child_id), "{rails}");

        // Khách ngoài cây: không có khách con, không thấy rào của khách cha.
        let children =
            ok(stranger.call_tool(tool("auth.list_child_tenants", json!({}))).await.unwrap());
        assert!(children["data"].as_array().unwrap().is_empty(), "{children}");
        let rails = ok(stranger.call_tool(tool("auth.list_guardrails", json!({}))).await.unwrap());
        assert!(rails["data"].as_array().unwrap().is_empty(), "{rails}");
    })
    .await
    .unwrap();
}
