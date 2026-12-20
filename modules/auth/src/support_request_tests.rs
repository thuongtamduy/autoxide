//! Khách duyệt từng lần khi nhân sự nền tảng xin vào, qua REST với module `auth` thật (khách nền tảng
//! và khách `shop`), cả SQLite và Postgres: chế độ mặc định `per_request` chặn cấp thẳng; xin → khách duyệt → vào được;
//! từ chối, huỷ, tắt hẳn; lần cấp chỉ đọc; lần cấp giữ kín theo văn bản của cơ quan có thẩm quyền; nhận lại kết quả
//! duyệt đồng thời chỉ cấp một lần.

use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use crate::role::RoleInput;
use crate::support_tests::{Setup, call, set_mode, settle, setup_in};

fn request_body(setup: &Setup, scope: &str, hours: u32) -> Value {
    json!({
        "tenant_id": setup.shop.id().as_uuid(),
        "role_id": setup.role_id,
        "scope": scope,
        "hours": hours,
        "reason": "Customer cannot see their orders",
        "ticket_reference": "HD-1042",
    })
}

/// `boss` (nhân sự nền tảng có `auth.support.request`) xin vào `shop`; chạy job mở yêu cầu duyệt. Trả id yêu cầu.
async fn requested(setup: &Setup) -> String {
    let body = request_body(setup, "write", 2);
    let (status, created) =
        call(setup, "POST", "/support-requests", &setup.platform_admin, None, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["data"]["status"], "pending");
    settle(&setup.app).await;
    created["data"]["id"].as_str().unwrap().to_owned()
}

async fn decide(
    setup: &Setup,
    id: &str,
    verdict: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let path = format!("/api/v1/kernel/approvals/{id}/{verdict}");
    let mut request = setup.app.post(&path).token(&setup.shop_admin);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    (status, if response.body().is_empty() { Value::Null } else { response.json() })
}

async fn shop_events(setup: &Setup) -> Vec<String> {
    settle(&setup.app).await;
    setup
        .shop
        .db()
        .read()
        .sql("SELECT name FROM auth_events WHERE tenant_id = :tenant ORDER BY id")
        .all::<(String,)>()
        .await
        .unwrap()
        .into_iter()
        .map(|(name,)| name)
        .collect()
}

#[tokio::test]
async fn mac_dinh_xin_roi_khach_duyet_moi_vao_duoc() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup_in(test).await;
        let (status, mode) =
            call(&setup, "GET", "/support-access/mode", &setup.shop_admin, None, None).await;
        assert_eq!(status, StatusCode::OK, "{mode}");
        assert_eq!(mode["data"]["mode"], "per_request");

        // Cấp thẳng `support` không được ở `per_request`.
        let grant = json!({
            "tenant_id": setup.shop.id().as_uuid(),
            "staff_user_id": setup.agent_id,
            "role_id": setup.role_id,
            "basis": "support",
            "reason": "Customer asked for help with their accounts",
            "hours": 2,
        });
        let (status, refused) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(grant)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(refused["code"], "auth.support_request_required");

        // Trần cố định 4 giờ.
        let body = request_body(&setup, "write", 5);
        let (status, long) =
            call(&setup, "POST", "/support-requests", &setup.platform_admin, None, Some(body))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{long}");
        assert_eq!(long["code"], "auth.support_duration_exceeded");

        let id = requested(&setup).await;
        let (status, _) =
            call(&setup, "GET", "/end-users", &setup.platform_admin, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "chưa duyệt thì chưa vào");

        // Khách thấy yêu cầu duyệt trong hộp việc, mang đúng id yêu cầu vào.
        let path = format!("/support-requests/{id}");
        let (_, pending) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(pending["data"]["approval_id"], id.as_str(), "{pending}");
        let inbox = setup
            .app
            .get("/api/v1/kernel/approvals")
            .token(&setup.shop_admin)
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(inbox["data"][0]["id"], id.as_str(), "{inbox}");
        assert!(shop_events(&setup).await.contains(&"auth.support_access_requested".to_owned()));

        let (status, answer) = decide(&setup, &id, "approve", None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        settle(&setup.app).await;
        let (_, approved) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(approved["data"]["status"], "approved", "{approved}");
        assert!(approved["data"]["grant_id"].is_string());

        let (status, listed) =
            call(&setup, "GET", "/end-users", &setup.platform_admin, Some("shop"), None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let (_, seen) = call(&setup, "GET", "/support-access", &setup.shop_admin, None, None).await;
        assert_eq!(seen["data"][0]["request_id"], id.as_str(), "{seen}");
        assert_eq!(seen["data"][0]["scope"], "write");
        // Nền tảng sửa role sau khi khách duyệt: lần cấp vẫn chỉ có bộ permission khách đã duyệt.
        let body = json!({
            "name": "support",
            "permissions": ["auth.end_users.read", "auth.roles.read"],
        });
        let path = format!("/roles/{}", setup.role_id);
        let (status, edited) =
            call(&setup, "PUT", &path, &setup.platform_admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        let (_, me) = call(&setup, "GET", "/me", &setup.platform_admin, Some("shop"), None).await;
        assert_eq!(me["data"]["permissions"], json!(["auth.end_users.read"]), "{me}");
        assert!(shop_events(&setup).await.contains(&"auth.support_access_granted".to_owned()));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_tu_choi_va_nguoi_xin_huy() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup_in(test).await;
        let id = requested(&setup).await;
        let (status, answer) =
            decide(&setup, &id, "reject", Some(json!({"reason": "Not now, please"}))).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        settle(&setup.app).await;
        let path = format!("/support-requests/{id}");
        let (_, rejected) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(rejected["data"]["status"], "rejected", "{rejected}");
        assert_eq!(rejected["data"]["reject_reason"], "Not now, please");
        assert!(rejected["data"]["grant_id"].is_null());

        let id = requested(&setup).await;
        let cancel = format!("/support-requests/{id}/cancel");
        let (status, cancelled) =
            call(&setup, "POST", &cancel, &setup.platform_admin, None, None).await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        assert_eq!(cancelled["data"]["status"], "cancelled");
        let (status, again) =
            call(&setup, "POST", &cancel, &setup.platform_admin, None, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{again}");
        assert_eq!(again["code"], "auth.support_request_closed");
        // Yêu cầu duyệt ở khách thôi chờ: duyệt không được nữa.
        let (status, late) = decide(&setup, &id, "approve", None).await;
        assert_eq!(
            (status, late["code"].as_str()),
            (StatusCode::CONFLICT, Some("kernel.approval_decided")),
            "{late}"
        );
        let (_, filtered) = call(
            &setup,
            "GET",
            "/support-requests?status=cancelled",
            &setup.platform_admin,
            None,
            None,
        )
        .await;
        assert_eq!(filtered["data"].as_array().unwrap().len(), 1, "{filtered}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_ho_tro_thu_hoi_lan_cap_va_huy_yeu_cau() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup_in(test).await;
        set_mode(&setup, "standing").await;
        let grant = json!({
            "tenant_id": setup.shop.id().as_uuid(),
            "staff_user_id": setup.agent_id,
            "role_id": setup.role_id,
            "basis": "support",
            "reason": "Customer asked for help with their accounts",
            "hours": 2,
        });
        let (status, granted) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(grant)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let id = requested(&setup).await;
        let (status, _) = call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::OK);

        set_mode(&setup, "disabled").await;
        let (status, _) = call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "tắt thì mất quyền ngay");
        let (_, seen) = call(&setup, "GET", "/support-access", &setup.shop_admin, None, None).await;
        assert!(seen["data"][0]["revoked_at"].is_string(), "{seen}");
        let path = format!("/support-requests/{id}");
        let (_, request) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(request["data"]["status"], "cancelled", "{request}");
        let body = request_body(&setup, "read", 1);
        let (status, refused) =
            call(&setup, "POST", "/support-requests", &setup.platform_admin, None, Some(body))
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "auth.support_access_disabled");
        let events = shop_events(&setup).await;
        assert!(events.contains(&"auth.support_access_mode_changed".to_owned()), "{events:?}");
        // Thu hồi khi tắt ghi ở outbox khách nền tảng (cùng transaction với việc thu hồi), rồi `support::relay` chuyển
        // sang khách: khách vẫn thấy event.
        assert!(events.contains(&"auth.support_access_revoked".to_owned()), "{events:?}");
        let platform: Vec<(String,)> = setup
            .app
            .default_tenant()
            .db()
            .read()
            .sql(
                "SELECT name FROM auth_events WHERE tenant_id = :tenant \
                 AND name = 'auth.support_access_revoked'",
            )
            .all()
            .await
            .unwrap();
        assert_eq!(platform.len(), 1, "{platform:?}");
        // Việc chờ duyệt của yêu cầu vừa huỷ đã được rút: khách không duyệt được nữa.
        let (status, late) = decide(&setup, &id, "approve", None).await;
        let refused = (status, late["code"].as_str());
        assert_eq!(refused, (StatusCode::CONFLICT, Some("kernel.approval_decided")), "{late}");

        // Nhân sự nền tảng không đổi chế độ hộ khách (không phải người của khách).
        let body = json!({"mode": "standing"});
        let (status, _) =
            call(&setup, "PUT", "/support-access/mode", &setup.agent, Some("shop"), Some(body))
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lan_cap_chi_doc_va_giu_kin_voi_khach() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let platform = services.tenant.clone();
        let role = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "support_write".to_owned(),
            description: String::new(),
            permissions: vec![
                "auth.roles.read".to_owned(),
                "auth.end_users.read".to_owned(),
                "auth.end_users.manage".to_owned(),
            ],
            grants: Vec::new(),
        };
        let role_id = services.roles.create(&platform, Actor::system(), role).await.unwrap().id;
        let shop = setup.shop.id().as_uuid();
        let grant = json!({
            "tenant_id": shop,
            "staff_user_id": setup.agent_id,
            "role_id": role_id,
            "basis": "legal_request",
            "legal_reference": "45/YC-CA",
            "reason": "Investigation of a reported fraud",
            "hours": 2,
            "scope": "read",
            "withhold_notice": true,
        });
        let (status, granted) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(grant)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let id = granted["data"]["id"].as_str().unwrap().to_owned();

        // Chỉ đọc: chỉ còn permission `risk = read` (bỏ cả ghi lẫn xem dữ liệu cá nhân), lý do `read_only`.
        let (status, me) = call(&setup, "GET", "/me", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!(me["data"]["permissions"], json!(["auth.roles.read"]), "{me}");
        let (status, refused) =
            call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["reason"], "read_only", "{refused}");
        // Mọi lệnh ghi bị từ chối trước handler, kể cả khi permission đòi hỏi còn giữ.
        let body = json!({"name": "x", "permissions": []});
        let (status, refused) =
            call(&setup, "POST", "/roles", &setup.agent, Some("shop"), Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "read_only_access", "{refused}");

        // Giữ kín: khách không thấy lần cấp, không có event; không tự thu hồi được.
        let (_, seen) = call(&setup, "GET", "/support-access", &setup.shop_admin, None, None).await;
        assert_eq!(seen["data"], json!([]), "{seen}");
        let events = shop_events(&setup).await;
        assert!(!events.iter().any(|name| name.starts_with("auth.support_access")), "{events:?}");
        let (status, _) =
            call(&setup, "DELETE", &format!("/support-access/{id}"), &setup.shop_admin, None, None)
                .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Không tự cấp cho mình; không cấp role vượt quyền người cấp (ở đây: tự cấp).
        let own = json!({
            "tenant_id": shop,
            "staff_user_id": me_id(&setup).await,
            "role_id": role_id,
            "basis": "legal_request",
            "legal_reference": "45/YC-CA",
            "reason": "Investigation of a reported fraud",
            "hours": 2,
        });
        let (status, refused) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(own)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["errors"][0]["field"], "staff_user_id", "{refused}");
        // Giữ kín chỉ với phạm vi `read`.
        let write = json!({
            "tenant_id": shop,
            "staff_user_id": setup.agent_id,
            "role_id": role_id,
            "basis": "legal_request",
            "legal_reference": "45/YC-CA",
            "reason": "Investigation of a reported fraud",
            "hours": 2,
            "scope": "write",
            "withhold_notice": true,
        });
        let (status, _) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(write)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        // `withhold_notice` chỉ cho `legal_request`.
        let bad = json!({
            "tenant_id": shop,
            "staff_user_id": setup.agent_id,
            "role_id": role_id,
            "basis": "support",
            "reason": "Customer asked for help with their accounts",
            "hours": 2,
            "withhold_notice": true,
        });
        let (status, _) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Gỡ cờ: khách thấy, có event.
        let path = format!("/support-grants/{id}/disclose?tenant_id={shop}");
        let (status, disclosed) =
            call(&setup, "POST", &path, &setup.platform_admin, None, None).await;
        assert_eq!(status, StatusCode::OK, "{disclosed}");
        let (_, seen) = call(&setup, "GET", "/support-access", &setup.shop_admin, None, None).await;
        assert_eq!(seen["data"][0]["id"], id.as_str(), "{seen}");
        // Đúng một event cấp (từ lần gỡ cờ); lần vào đầu lúc còn giữ kín không tới khách.
        let events = shop_events(&setup).await;
        let count = |name: &str| events.iter().filter(|seen| *seen == name).count();
        assert_eq!(count("auth.support_access_granted"), 1, "{events:?}");
        assert_eq!(count("auth.support_access_started"), 0, "{events:?}");
    })
    .await
    .unwrap();
}

/// Kết quả duyệt đến hai lần cùng lúc (event nhận lại): chỉ một lần cấp.
#[tokio::test]
async fn nhan_lai_ket_qua_duyet_dong_thoi_chi_cap_mot_lan() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let id = requested(&setup).await;
        // Bấm duyệt thật (kernel giữ quyền người duyệt lúc bấm), chưa chạy event: rồi giao kết quả hai lần cùng lúc.
        let (status, approved) = decide(&setup, &id, "approve", None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let (_, me) = call(&setup, "GET", "/me", &setup.shop_admin, None, None).await;
        let owner = me["data"]["id"].as_str().unwrap().to_owned();
        let support = crate::support::SupportService {
            tenants: setup.app.tenant_directory(&crate::testing::manifest()),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            max_hours: 8,
            catalog: services.roles.catalog().clone(),
            jobs: autoxide_kernel::job::JobQueue::new("auth"),
            mfa_policy: Default::default(),
        };
        let decision: autoxide_kernel::unstable::approvals::ApprovalDecided =
            serde_json::from_value(json!({
                "approval_id": id,
                "status": "approved",
                "requested_by": uuid::Uuid::now_v7(),
                "kind": "auth.support_access",
                "reference": id,
                "decided_by": owner,
            }))
            .unwrap();
        let (first, second) = tokio::join!(
            support.decided(&setup.shop, &decision),
            support.decided(&setup.shop, &decision)
        );
        // Một bên có thể vấp khoá / unique; không bên nào được cấp thêm.
        assert!(first.is_ok() || second.is_ok(), "{first:?} {second:?}");
        let count = autoxide_testkit::all_tenants(setup.app.database())
            .read()
            .sql("SELECT id FROM auth_support_grant WHERE request_id = :id")
            .bind("id", uuid::Uuid::parse_str(&id).unwrap())
            .all::<(uuid::Uuid,)>()
            .await
            .unwrap()
            .len();
        assert_eq!(count, 1);
    })
    .await
    .unwrap();
}

/// Lượt quét: yêu cầu chờ quá hạn thành `expired`; lần cấp vừa hết hạn có event ở khách, một lần.
#[tokio::test]
async fn luot_quet_ghi_het_han() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let id = requested(&setup).await;
        set_mode(&setup, "standing").await;
        let grant = json!({
            "tenant_id": setup.shop.id().as_uuid(),
            "staff_user_id": setup.agent_id,
            "role_id": setup.role_id,
            "basis": "support",
            "reason": "Customer asked for help with their accounts",
            "hours": 1,
        });
        let (status, granted) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(grant)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let past =
            autoxide_kernel::time::Timestamp::now() - autoxide_kernel::time::Duration::from_mins(1);
        let write =
            autoxide_testkit::all_tenants(setup.app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE auth_support_grant SET expires_at = :past")
            .bind("past", past)
            .execute()
            .await
            .unwrap();
        write
            .sql("UPDATE auth_support_requests SET expires_at = :past")
            .bind("past", past)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let support = crate::support::SupportService {
            tenants: setup.app.tenant_directory(&crate::testing::manifest()),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            max_hours: 8,
            catalog: services.roles.catalog().clone(),
            jobs: autoxide_kernel::job::JobQueue::new("auth"),
            mfa_policy: Default::default(),
        };
        support.sweep().await.unwrap();
        support.sweep().await.unwrap();
        let path = format!("/support-requests/{id}");
        let (_, request) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(request["data"]["status"], "expired", "{request}");
        let expired = shop_events(&setup)
            .await
            .into_iter()
            .filter(|name| name == "auth.support_access_expired")
            .count();
        assert_eq!(expired, 1);
    })
    .await
    .unwrap();
}

/// Id của người gọi `boss` (quản trị khách nền tảng).
async fn me_id(setup: &Setup) -> String {
    let (_, me) = call(setup, "GET", "/me", &setup.platform_admin, None, None).await;
    me["data"]["id"].as_str().unwrap().to_owned()
}

fn service(setup: &Setup, services: &crate::testing::Services) -> crate::support::SupportService {
    crate::support::SupportService {
        tenants: setup.app.tenant_directory(&crate::testing::manifest()),
        outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        max_hours: 8,
        catalog: services.roles.catalog().clone(),
        jobs: autoxide_kernel::job::JobQueue::new("auth"),
        mfa_policy: Default::default(),
    }
}

/// Người xin không xin role vượt quyền của mình; người "duyệt" không phải người của khách có quyền ở gốc thì yêu cầu
/// thành `rejected`; lần cấp thẳng cũ không dùng được khi khách chuyển sang `per_request`.
#[tokio::test]
async fn khong_xin_vuot_quyen_va_nguoi_duyet_phai_co_quyen_o_goc() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let support = service(&setup, &services);
        let platform = services.tenant.id();
        let only_request = autoxide_kernel::access::Principal::with_grants(
            setup.agent_id,
            [(
                "auth.support.request".to_owned(),
                autoxide_kernel::access::Grant::new(
                    autoxide_kernel::tenancy::root_of(platform),
                    autoxide_kernel::access::Scope::Tenant,
                ),
            )],
        )
        .in_tenant(platform);
        let input = crate::support::requests::NewSupportRequest {
            tenant_id: setup.shop.id().as_uuid(),
            role_id: setup.role_id,
            scope: "read".to_owned(),
            hours: 1,
            reason: "Customer cannot see their orders".to_owned(),
            ticket_reference: None,
        };
        let refused = support.request(&only_request, input).await.unwrap_err();
        assert_eq!(refused.code(), "validation_failed", "{refused:?}");

        let id = requested(&setup).await;
        let decision: autoxide_kernel::unstable::approvals::ApprovalDecided =
            serde_json::from_value(json!({
                "approval_id": id,
                "status": "approved",
                "requested_by": uuid::Uuid::now_v7(),
                "kind": "auth.support_access",
                "reference": id,
                "decided_by": setup.agent_id,
            }))
            .unwrap();
        support.decided(&setup.shop, &decision).await.unwrap();
        let path = format!("/support-requests/{id}");
        let (_, request) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(request["data"]["status"], "rejected", "{request}");
        assert_eq!(request["data"]["reject_reason"], "approver_out_of_scope");

        set_mode(&setup, "standing").await;
        let grant = json!({
            "tenant_id": setup.shop.id().as_uuid(),
            "staff_user_id": setup.agent_id,
            "role_id": setup.role_id,
            "basis": "support",
            "reason": "Customer asked for help with their accounts",
            "hours": 2,
        });
        let (status, granted) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(grant)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let (status, _) = call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::OK);
        set_mode(&setup, "per_request").await;
        let (status, _) = call(&setup, "GET", "/end-users", &setup.agent, Some("shop"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "lần cấp thẳng không dùng được ở `per_request`");
    })
    .await
    .unwrap();
}

/// Nhân sự nền tảng "xem như" một người của khách: chỉ khi đang vào bằng lần cấp `support` có
/// `auth.view_as`; thu hồi lần cấp thì phiên xem thôi dùng được ngay; lần cấp `legal_request` không mở được.
#[tokio::test]
async fn nhan_su_nen_tang_xem_nhu_bang_lan_cap_ho_tro() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        set_mode(&setup, "standing").await;
        let platform = services.tenant.clone();
        let role = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "support_view".to_owned(),
            description: String::new(),
            permissions: vec!["auth.view_as".to_owned(), "auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let role_id = services.roles.create(&platform, Actor::system(), role).await.unwrap().id;
        let input = crate::user::NewUser {
            email: "clerk@shop.example".to_owned(),
            name: "Clerk".to_owned(),
            password: Some("correct horse battery staple".to_owned()),
        };
        let clerk = services.users.create(&setup.shop, Actor::system(), input).await.unwrap().id;
        let shop = setup.shop.id().as_uuid();
        let grant = |basis: &str| {
            json!({
                "tenant_id": shop,
                "staff_user_id": setup.agent_id,
                "role_id": role_id,
                "basis": basis,
                "legal_reference": "45/YC-CA",
                "reason": "Customer asked for help with their accounts",
                "hours": 2,
            })
        };
        let (status, legal) = call(
            &setup,
            "POST",
            "/support-grants",
            &setup.platform_admin,
            None,
            Some(grant("legal_request")),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{legal}");
        let body = json!({"target_user_id": clerk});
        let (status, refused) =
            call(&setup, "POST", "/view-as", &setup.agent, Some("shop"), Some(body.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "auth.view_as_legal_request");
        let legal_id = legal["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/support-grants/{legal_id}?tenant_id={shop}");
        let (status, _) = call(&setup, "DELETE", &path, &setup.platform_admin, None, None).await;
        assert_eq!(status, StatusCode::OK);

        let (status, granted) = call(
            &setup,
            "POST",
            "/support-grants",
            &setup.platform_admin,
            None,
            Some(grant("support")),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let (status, opened) =
            call(&setup, "POST", "/view-as", &setup.agent, Some("shop"), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        let view = opened["data"]["token"].as_str().unwrap().to_owned();
        let (status, me) = call(&setup, "GET", "/me", &view, None, None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!(me["data"]["id"], json!(clerk));

        // Người bị xem được nâng thành chủ khách giữa phiên: phiên xem thôi dùng được ngay (kiểm lại mỗi request).
        let write = setup.shop.db().begin_write().await.unwrap();
        crate::role::grant_admin(&write, &setup.shop, clerk).await.unwrap();
        write.commit().await.unwrap();
        crate::testing::admin_without_mfa(&setup.shop).await;
        let (status, ended) = call(&setup, "GET", "/me", &view, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{ended}");
        // Khách thu hồi lần cấp: phiên xem thôi dùng được ngay.
        let id = granted["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) =
            call(&setup, "DELETE", &format!("/support-access/{id}"), &setup.shop_admin, None, None)
                .await;
        assert_eq!(status, StatusCode::OK);
        let (status, ended) = call(&setup, "GET", "/me", &view, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{ended}");
    })
    .await
    .unwrap();
}

/// Người duyệt yêu cầu vào hỗ trợ xét theo quyền LÚC BẤM DUYỆT (kernel giữ lại): `lead` có
/// `auth.support_access.approve` ở một nhánh (không điều kiện — đủ để kernel cho bấm) và ở nút gốc chỉ qua membership có
/// điều kiện IP. Request không biết địa chỉ → điều kiện không thoả lúc bấm → từ chối `approver_out_of_scope`. Trước đây
/// dựng lại quyền ngoài request (điều kiện coi như thoả) nên được duyệt.
#[tokio::test]
async fn duyet_vao_ho_tro_theo_quyen_luc_bam_duyet() {
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let shop = setup.shop.id();
        let write =
            autoxide_testkit::all_tenants(setup.app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, shop).await.unwrap();
        let branch = OrgId::from_uuid(uuid::Uuid::now_v7());
        OrgTree::insert(&write, shop, branch, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let approver = RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "approver".to_owned(),
            description: String::new(),
            permissions: vec!["auth.support_access.approve".to_owned()],
            grants: Vec::new(),
        };
        let role = services.roles.create(&setup.shop, Actor::system(), approver).await.unwrap().id;
        let input = crate::user::NewUser {
            email: "lead@shop.example".to_owned(),
            name: "Lead".to_owned(),
            password: Some("correct horse battery staple".to_owned()),
        };
        let lead_id = services.users.create(&setup.shop, Actor::system(), input).await.unwrap().id;
        let memberships = json!({"memberships": [
            {"org_id": branch.as_uuid(), "role_ids": [role]},
            {"org_id": root.as_uuid(), "role_ids": [role],
             "conditions": {"allowed_ips": ["203.0.113.0/24"]}},
        ]});
        let path = format!("/users/{lead_id}/memberships");
        let (status, saved) =
            call(&setup, "PUT", &path, &setup.shop_admin, Some("shop"), Some(memberships)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let login = setup
            .app
            .post("/api/v1/auth/login")
            .header("autoxide-tenant", "shop")
            .json(json!({"email": "lead@shop.example", "password": "correct horse battery staple"}))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status_code(), StatusCode::OK, "{}", login.json());
        let lead = login.json()["data"]["access_token"].as_str().unwrap().to_owned();

        let id = requested(&setup).await;
        let answer = setup
            .app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token(&lead)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        settle(&setup.app).await;
        let path = format!("/support-requests/{id}");
        let (_, request) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(request["data"]["status"], "rejected", "{request}");
        assert_eq!(request["data"]["reject_reason"], "approver_out_of_scope");
    })
    .await
    .unwrap();
}

/// Nhân sự nền tảng chỉ giữ một permission ở phạm vi hẹp (một nút của khách nền tảng) không xin được vào khách bằng
/// role cho permission đó cả khách: so cả phạm vi, không chỉ tên.
#[tokio::test]
async fn quyen_hep_o_khach_nen_tang_khong_xin_duoc_role_rong() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let platform = services.tenant.clone();
        let role = |name: &str, permissions: &[&str], grants| RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: name.to_owned(),
            description: String::new(),
            permissions: permissions.iter().map(|permission| (*permission).to_owned()).collect(),
            grants,
        };
        let narrow = vec![("notes.read".to_owned(), autoxide_kernel::access::Scope::Unit)];
        let requester = role("narrow_requester", &["auth.support.request"], narrow);
        let requester = services.roles.create(&platform, Actor::system(), requester).await.unwrap();
        let wide = role("notes_reader", &["notes.read"], Vec::new());
        let wide = services.roles.create(&platform, Actor::system(), wide).await.unwrap();
        services
            .roles
            .set_user_roles(&platform, Actor::system(), setup.agent_id, vec![requester.id])
            .await
            .unwrap();
        let body = json!({
            "tenant_id": setup.shop.id().as_uuid(),
            "role_id": wide.id,
            "scope": "read",
            "hours": 2,
            "reason": "Customer cannot see their notes",
        });
        let (status, refused) =
            call(&setup, "POST", "/support-requests", &setup.agent, None, Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["errors"][0]["code"], "exceeds_own", "{refused}");
    })
    .await
    .unwrap();
}
