//! Xuất dữ liệu khách — ai được xuất khách nào: nhân sự nền
//! tảng có `kernel.tenants.operate` không xuất được khách khác chỉ bằng đường dẫn, phải VÀO khách đó
//! (header `Autoxide-Tenant`, ở bản thật là lần cấp quyền vào hỗ trợ còn hạn); mỗi lượt xin ghi event
//! vào chính khách bị xuất. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde_json::Value;
use uuid::Uuid;

async fn app(test: &TestDatabase) -> TestApp {
    app_with(test, Arc::new(MemoryStorage::new())).await
}

pub(super) async fn app_with(test: &TestDatabase, storage: Arc<MemoryStorage>) -> TestApp {
    app_with_store(test, storage).await
}

/// Như [`app_with`], với nơi lưu bất kỳ (test bọc nơi lưu để chặn giữa lúc ghi).
pub(super) async fn app_with_store(test: &TestDatabase, storage: Arc<dyn Storage>) -> TestApp {
    // Bản xuất cần nơi lưu file (ở bản thật: module `files`).
    TestApp::builder(test)
        .provide::<dyn Storage>(storage)
        .tenant("acme")
        .user("ops", 1, &["kernel.tenants.operate"])
        .user("staff", 4, &["kernel.tenants.manage", "kernel.sandboxes.manage"])
        .user_in("acme", "owner", 2, &["kernel.data.export"])
        // Quản trị của khách: có mọi permission, kể cả tên `kernel.tenants.operate`, nhưng không phải nhân sự nền tảng.
        .principal_in(
            "acme",
            "admin",
            autoxide_kernel::access::Principal::with_all_permissions(Uuid::from_u128(5)),
        )
        // Agent của khách, cùng permission với `owner`: tạo link tải phải có người duyệt.
        .principal_in(
            "acme",
            "agent",
            autoxide_kernel::access::Principal::new(
                Uuid::from_u128(6),
                ["kernel.data.export".to_owned()],
            )
            .with_actor_kind(autoxide_kernel::access::ActorKind::Agent),
        )
        .tenant("beta")
        .domain("beta", "shop-beta.test")
        .user_in("beta", "stranger", 3, &["kernel.data.export"])
        .build()
        .await
        .unwrap()
}

pub(super) async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: &str,
    enter: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, uri).token(who);
    if let Some(tenant) = enter {
        request = request.header("autoxide-tenant", tenant);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

/// Người làm của các event `name` trong database của khách `tenant`.
pub(super) async fn actors(tenant: &TenantContext, name: &str) -> Vec<Option<Uuid>> {
    let select = Query::select()
        .column(Alias::new("actor_user_id"))
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .order_by(Alias::new("id"), sea_orm::sea_query::Order::Asc)
        .to_owned();
    let rows = tenant.database().read().query_all(&select).await.unwrap();
    rows.iter().map(|row| row.try_get::<Option<Uuid>>("", "actor_user_id").unwrap()).collect()
}

#[tokio::test]
async fn nhan_su_nen_tang_phai_vao_khach_moi_xuat_duoc_va_khach_thay_vet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());

        // Chỉ có `kernel.tenants.operate`, chưa vào khách: không xin, không xem được.
        for method in [Method::POST, Method::GET] {
            let (status, body) = call(&app, method, &base, "ops", None).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("kernel.export_needs_tenant_access")),
                "{body}"
            );
        }
        let (status, _) =
            call(&app, Method::POST, "/api/v1/kernel/tenants/acme/exports", "ops", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(actors(&acme, "kernel.tenant_export_requested").await.is_empty());

        // Đã vào khách (ở bản thật: lần cấp quyền vào hỗ trợ): xin được, khách thấy ai xin.
        let (status, export) = call(&app, Method::POST, &base, "ops", Some("acme")).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        assert_eq!(
            actors(&acme, "kernel.tenant_export_requested").await,
            [Some(Uuid::from_u128(1))]
        );
        let (status, listed) = call(&app, Method::GET, &base, "ops", Some("acme")).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);

        // Tải về và tạo link: khách thấy ai lấy dữ liệu của mình.
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let id = export["data"]["id"].as_str().unwrap();
        let content = app
            .get(&format!("{base}/{id}/content"))
            .token("ops")
            .header("autoxide-tenant", "acme")
            .send()
            .await
            .unwrap();
        assert_eq!(content.status_code(), StatusCode::OK);
        let (status, link) =
            call(&app, Method::POST, &format!("{base}/{id}/link"), "owner", None).await;
        assert_eq!(status, StatusCode::OK, "{link}");
        // Trang trên tên miền của khách khác không tải được bằng link của `acme`.
        let foreign = app
            .get(link["data"]["url"].as_str().unwrap())
            .header("origin", "https://shop-beta.test")
            .send()
            .await
            .unwrap();
        assert_eq!(foreign.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(foreign.json()["code"], "kernel.export_link_invalid");
        let opened = app.get(link["data"]["url"].as_str().unwrap()).send().await.unwrap();
        assert_eq!(opened.status_code(), StatusCode::OK);
        assert_eq!(
            actors(&acme, "kernel.tenant_export_accessed").await,
            [Some(Uuid::from_u128(1)), Some(Uuid::from_u128(2)), None]
        );

        // Quản trị của chính khách vẫn xin được; người của khách khác thì như không có khách đó.
        let (status, _) = call(&app, Method::POST, &base, "owner", None).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, body) = call(&app, Method::POST, &base, "stranger", None).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("tenant_not_found"))
        );

        // Khách nền tảng: nhân sự của nó xuất được chính nó.
        let (status, body) =
            call(&app, Method::POST, "/api/v1/kernel/tenants/default/exports", "ops", None).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    })
    .await
    .unwrap();
}

/// Sandbox sao cấu hình và sản phẩm của khách: nhân sự nền tảng cũng phải vào khách trước.
#[tokio::test]
async fn nhan_su_nen_tang_khong_tao_sandbox_cua_khach_chua_vao() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let path = format!("/api/v1/kernel/tenants/{}/sandboxes", acme.id());
        let answer = app
            .request(Method::POST, &path)
            .token("staff")
            .json(serde_json::json!({"name": "Copy"}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            (answer.status_code(), answer.json()["code"].as_str().map(str::to_owned)),
            (StatusCode::FORBIDDEN, Some("tenancy.sandbox_needs_tenant_access".to_owned()))
        );
    })
    .await
    .unwrap();
}

/// Huỷ lượt xuất: lượt đang chờ không bao giờ chạy, khách thấy ai huỷ; lượt đã xong thì không huỷ
/// được. Qua MCP, client khai extension tasks nhận task và huỷ bằng `tasks/cancel` — cùng service với REST.
#[tokio::test]
async fn huy_luot_xuat_qua_rest_va_task_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();

        let (status, export) = call(&app, Method::POST, &base, "owner", None).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let cancel = format!("{base}/{id}/cancel");
        // Người của khách khác: như không có khách đó.
        let (status, _) = call(&app, Method::POST, &cancel, "stranger", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, cancelled) = call(&app, Method::POST, &cancel, "owner", None).await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        assert_eq!(cancelled["data"]["status"], "cancelled");
        // Job chạy sau đó không làm gì; huỷ lại trả đúng lượt đã huỷ.
        while worker.run_once().await.unwrap() > 0 {}
        let (_, after) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(after["data"]["status"], "cancelled");
        assert_eq!(after["data"]["size"], Value::Null);
        let (status, _) = call(&app, Method::POST, &cancel, "owner", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            actors(&acme, "kernel.tenant_export_cancelled").await,
            [Some(Uuid::from_u128(2))]
        );

        // Qua MCP: task, rồi huỷ bằng `tasks/cancel`.
        let mcp = app.mcp("owner").await.unwrap().with_client_capabilities(
            serde_json::json!({"extensions": {"io.modelcontextprotocol/tasks": {}}}),
        );
        let task = mcp
            .request("tools/call", serde_json::json!({"name": "kernel.export_tenant"}))
            .await
            .unwrap();
        assert_eq!(task["resultType"], "task", "{task}");
        // `ttlMs`: hạn lưu file của lượt xuất (mặc định 30 ngày), không còn `null`.
        let thirty_days = 30_u64 * 24 * 3600 * 1000;
        assert_eq!(task["ttlMs"], thirty_days, "{task}");
        let task_id = task["taskId"].as_str().unwrap().to_owned();
        let polled =
            mcp.request("tasks/get", serde_json::json!({"taskId": task_id})).await.unwrap();
        assert_eq!(polled["status"], "working");
        assert_eq!(polled["ttlMs"], thirty_days, "{polled}");
        mcp.request("tasks/cancel", serde_json::json!({"taskId": task_id})).await.unwrap();
        let polled =
            mcp.request("tasks/get", serde_json::json!({"taskId": task_id})).await.unwrap();
        assert_eq!(polled["status"], "cancelled", "{polled}");

        // Tool `cancel_tenant_export` gọi thẳng: cùng service với REST; gọi lại trả đúng lượt đã huỷ.
        let (_, pending) = call(&app, Method::POST, &base, "owner", None).await;
        let pending = pending["data"]["id"].as_str().unwrap().to_owned();
        let direct = app.mcp("owner").await.unwrap();
        for _ in 0..2 {
            let result = direct
                .call_tool(autoxide_testkit::tool(
                    "kernel.cancel_tenant_export",
                    serde_json::json!({"export_id": pending}),
                ))
                .await
                .unwrap();
            assert_ne!(result.is_error, Some(true), "{result:?}");
            assert!(format!("{result:?}").contains("cancelled"), "{result:?}");
        }

        // Lượt đã xong: không huỷ được.
        let (_, ready) = call(&app, Method::POST, &base, "owner", None).await;
        while worker.run_once().await.unwrap() > 0 {}
        let ready = ready["data"]["id"].as_str().unwrap();
        let (status, body) =
            call(&app, Method::POST, &format!("{base}/{ready}/cancel"), "owner", None).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("kernel.export_not_cancellable")),
            "{body}"
        );
    })
    .await
    .unwrap();
}

/// Ai được huỷ: chỉ người đã xin hay nhân sự nền tảng; quản trị của khách không dừng được lượt nhân sự nền tảng
/// xin. Hai lần huỷ cùng lúc: đúng một event. Lượt đang `running` (worker trước dừng giữa chừng) bị huỷ thì lần chạy
/// lại không làm gì. Task giả trỏ sang khách khác: như task không có.
#[tokio::test]
async fn huy_luot_xuat_dung_nguoi_dong_thoi_va_task_gia() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());

        // Nhân sự nền tảng (đã vào khách) xin; quản trị của khách không huỷ được, nhân sự thì được.
        let (_, export) = call(&app, Method::POST, &base, "ops", Some("acme")).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let cancel = format!("{base}/{id}/cancel");
        for who in ["owner", "admin"] {
            let (status, body) = call(&app, Method::POST, &cancel, who, None).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("kernel.export_not_yours")),
                "{who}"
            );
        }

        // Worker trước dừng giữa chừng: lượt nằm ở `running`.
        let running = Query::update()
            .table(Alias::new("kernel_tenant_exports"))
            .value(Alias::new("status"), "running")
            .and_where(Expr::col(Alias::new("id")).eq(Uuid::parse_str(&id).unwrap()))
            .to_owned();
        app.database().write().execute(&running).await.unwrap();

        // Hai lần huỷ cùng lúc: cả hai trả `cancelled`, khách thấy đúng một event.
        let (first, second) = tokio::join!(
            call(&app, Method::POST, &cancel, "ops", Some("acme")),
            call(&app, Method::POST, &cancel, "ops", Some("acme")),
        );
        assert_eq!((first.0, second.0), (StatusCode::OK, StatusCode::OK));
        assert_eq!(first.1["data"]["status"], "cancelled");
        assert_eq!(second.1["data"]["status"], "cancelled");
        assert_eq!(actors(&acme, "kernel.tenant_export_cancelled").await.len(), 1);
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (_, after) =
            call(&app, Method::GET, &format!("{base}/{id}"), "ops", Some("acme")).await;
        assert_eq!(after["data"]["status"], "cancelled");
        assert_eq!(after["data"]["size"], Value::Null);

        // Người của khách `beta` dựng task trỏ vào lượt của `acme`: như task không có.
        use base64::Engine as _;
        let forged = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            serde_json::json!({
                "tool": "kernel.export_tenant",
                "arguments": {"tenant": acme.id().as_uuid(), "export_id": id},
                "created_at": "2020-01-01T00:00:00Z",
                "nonce": Uuid::nil(),
            })
            .to_string(),
        );
        let stranger = app.mcp("stranger").await.unwrap().with_client_capabilities(
            serde_json::json!({"extensions": {"io.modelcontextprotocol/tasks": {}}}),
        );
        for method in ["tasks/get", "tasks/cancel"] {
            let refused =
                stranger.request(method, serde_json::json!({"taskId": forged})).await.unwrap_err();
            assert_eq!(refused.error.unwrap()["code"], -32602, "{method}");
        }
    })
    .await
    .unwrap();
}

/// Đổi trạng thái (database điều khiển) và ghi event (database của khách) là hai transaction: ghi event lỗi sau khi
/// lượt đã thành `cancelled` thì lần huỷ lại ghi bù đúng một event. Trước bản vá, lần huỷ lại thấy `cancelled` và
/// trả luôn — khách không bao giờ thấy event huỷ.
#[tokio::test]
async fn huy_lai_ghi_bu_event_huy_bi_mat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();

        // Như lần huỷ đã đổi trạng thái rồi ghi event lỗi.
        let cancelled = Query::update()
            .table(Alias::new("kernel_tenant_exports"))
            .value(Alias::new("status"), "cancelled")
            .value(Alias::new("updated_at"), autoxide_kernel::time::Timestamp::now())
            .and_where(Expr::col(Alias::new("id")).eq(Uuid::parse_str(&id).unwrap()))
            .to_owned();
        app.database().write().execute(&cancelled).await.unwrap();
        assert!(actors(&acme, "kernel.tenant_export_cancelled").await.is_empty());

        let cancel = format!("{base}/{id}/cancel");
        for _ in 0..2 {
            let (status, body) = call(&app, Method::POST, &cancel, "owner", None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["data"]["status"], "cancelled");
        }
        assert_eq!(
            actors(&acme, "kernel.tenant_export_cancelled").await,
            [Some(Uuid::from_u128(2))]
        );
    })
    .await
    .unwrap();
}

/// Lượt xuất lỗi (nơi lưu tạm hỏng) còn lượt thử thì vẫn `running`, có `error`, và job chạy lại làm xong; lượt thử
/// cuối lỗi mới thành `failed`. Trước bản vá, lỗi đầu tiên đặt `failed` và lần chạy lại của job (`max_attempts: 3`)
/// thấy `failed` nên không làm gì.
#[tokio::test]
async fn luot_xuat_loi_duoc_job_chay_lai() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let app = app_with(test, storage.clone()).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();
        // Lần chạy lại tới hạn ngay (bỏ khoảng chờ backoff).
        let due_now = || {
            Query::update()
                .table(Alias::new("kernel_jobs"))
                .value(Alias::new("run_at"), autoxide_kernel::time::Timestamp::now())
                .and_where(Expr::col(Alias::new("kind")).eq("kernel.export_tenant"))
                .to_owned()
        };

        // Chạy hết việc tới hạn (lần đầu có các job lịch); job lỗi hẹn lại sau (backoff) nên vòng dừng.
        let drain = async || while worker.run_once().await.unwrap() > 0 {};
        drain().await;
        storage.fail_writes(true);
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let get = format!("{base}/{}", export["data"]["id"].as_str().unwrap());
        drain().await;
        let (_, after) = call(&app, Method::GET, &get, "owner", None).await;
        assert_eq!(after["data"]["status"], "running", "{after}");
        assert!(after["data"]["error"].is_string(), "{after}");

        storage.fail_writes(false);
        app.database().write().execute(&due_now()).await.unwrap();
        drain().await;
        let (_, after) = call(&app, Method::GET, &get, "owner", None).await;
        assert_eq!(after["data"]["status"], "ready", "{after}");
        assert_eq!(after["data"]["error"], Value::Null, "{after}");

        // Lượt thử cuối cũng lỗi: `failed`.
        storage.fail_writes(true);
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let get = format!("{base}/{}", export["data"]["id"].as_str().unwrap());
        drain().await;
        for _ in 0..2 {
            app.database().write().execute(&due_now()).await.unwrap();
            drain().await;
        }
        let (_, after) = call(&app, Method::GET, &get, "owner", None).await;
        assert_eq!(after["data"]["status"], "failed", "{after}");
    })
    .await
    .unwrap();
}

/// Người làm đầy đủ (người, API key, đường vào, loại) của các event `name` trong database của khách `tenant`.
async fn full_actors(tenant: &TenantContext, name: &str) -> Vec<String> {
    let select = Query::select()
        .columns(
            ["actor_user_id", "actor_api_key_id", "actor_access", "actor_access_id", "actor_kind"]
                .map(Alias::new),
        )
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .to_owned();
    let rows = tenant.database().read().query_all(&select).await.unwrap();
    rows.iter()
        .map(|row| {
            let id = |column| row.try_get::<Option<Uuid>>("", column).unwrap();
            let text = |column| row.try_get::<Option<String>>("", column).unwrap();
            format!(
                "{:?} {:?} {:?} {:?} {:?}",
                id("actor_user_id"),
                id("actor_api_key_id"),
                text("actor_access"),
                id("actor_access_id"),
                text("actor_kind")
            )
        })
        .collect()
}

/// Xin xuất (database điều khiển) và ghi event `kernel.tenant_export_requested` (database của khách) là hai
/// transaction: ghi event lỗi sau khi lượt đã tạo thì job của lượt ghi bù đúng một event, đúng người xin (cùng người,
/// key, đường vào, loại như lúc xin; giữ đủ các trường qua payload có unit test ở `exports/run.rs`) — không phải người
/// xin lại sau. Trước bản vá event mất hẳn: khách không bao giờ thấy ai đã xin xuất dữ liệu.
#[tokio::test]
async fn job_ghi_bu_event_xin_xuat_bi_mat_dung_nguoi_xin() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (status, export) = call(&app, Method::POST, &base, "ops", Some("acme")).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let original = full_actors(&acme, "kernel.tenant_export_requested").await;
        assert_eq!(original.len(), 1);
        assert!(
            original[0].starts_with(&format!("{:?}", Some(Uuid::from_u128(1)))),
            "{original:?}"
        );

        // Như lần xin đã tạo lượt rồi ghi event lỗi.
        let lost = Query::delete()
            .from_table(Alias::new("kernel_events"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(acme.id().as_uuid()))
            .and_where(Expr::col(Alias::new("name")).eq("kernel.tenant_export_requested"))
            .to_owned();
        acme.database().write().execute(&lost).await.unwrap();

        // Người khác xin lại (hai lần cùng lúc): cùng lượt, không ghi tên họ.
        let (first, second) = tokio::join!(
            call(&app, Method::POST, &base, "owner", None),
            call(&app, Method::POST, &base, "owner", None),
        );
        for (status, body) in [first, second] {
            assert!(status.is_success(), "{status} {body}");
            assert_eq!(body["data"]["id"], id.as_str());
        }
        assert!(full_actors(&acme, "kernel.tenant_export_requested").await.is_empty());

        // Job của lượt ghi bù trước khi ghi file: đúng một event, đúng người xin với đủ đường vào.
        while worker.run_once().await.unwrap() > 0 {}
        let (_, after) =
            call(&app, Method::GET, &format!("{base}/{id}"), "ops", Some("acme")).await;
        assert_eq!(after["data"]["status"], "ready", "{after}");
        assert_eq!(full_actors(&acme, "kernel.tenant_export_requested").await, original);

        // Lượt mới ghi được ngay: job không ghi thêm bản nào.
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        assert_eq!(export["data"]["status"], "pending", "{export}");
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(
            actors(&acme, "kernel.tenant_export_requested").await,
            [Some(Uuid::from_u128(1)), Some(Uuid::from_u128(2))]
        );
    })
    .await
    .unwrap();
}

/// Job xếp trước bản vá (payload chưa có người xin): lần xin đã ghi event, job không ghi thêm. Lượt chờ quá lâu (event
/// không còn ghi bù an toàn được — event đã giao bị xoá sau 7 ngày) mà chưa có event: lượt thất bại, không có file nào.
#[tokio::test]
async fn job_cu_khong_ghi_them_va_luot_qua_han_khong_xuat_ma_thieu_event() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let app = app_with(test, storage.clone()).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let exported = async || {
            let keys = storage.keys().await.unwrap();
            keys.into_iter().filter(|key| key.contains("exports/")).count()
        };

        // Payload cũ: chỉ `export_id`.
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let old_payload = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("payload"), serde_json::json!({"export_id": id}).to_string())
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.export_tenant"))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .to_owned();
        app.database().write().execute(&old_payload).await.unwrap();
        // Bản trước ghi event bằng id ngẫu nhiên: id cố định không chặn được bản thứ hai nếu job cũ có ghi.
        let random_id = Query::update()
            .table(Alias::new("kernel_events"))
            .value(Alias::new("id"), Uuid::now_v7())
            .and_where(Expr::col(Alias::new("tenant_id")).eq(acme.id().as_uuid()))
            .and_where(Expr::col(Alias::new("name")).eq("kernel.tenant_export_requested"))
            .to_owned();
        acme.database().write().execute(&random_id).await.unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (_, after) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(after["data"]["status"], "ready", "{after}");
        assert_eq!(
            actors(&acme, "kernel.tenant_export_requested").await,
            [Some(Uuid::from_u128(2))]
        );
        assert_eq!(exported().await, 1);

        // Lượt chờ quá lâu, event bị mất: thất bại, không xuất.
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let lost = Query::delete()
            .from_table(Alias::new("kernel_events"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(acme.id().as_uuid()))
            .and_where(Expr::col(Alias::new("name")).eq("kernel.tenant_export_requested"))
            .to_owned();
        acme.database().write().execute(&lost).await.unwrap();
        let waited = Query::update()
            .table(Alias::new("kernel_tenant_exports"))
            .value(
                Alias::new("created_at"),
                autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_hours(24 * 7),
            )
            .and_where(Expr::col(Alias::new("id")).eq(Uuid::parse_str(&id).unwrap()))
            .to_owned();
        app.database().write().execute(&waited).await.unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (_, after) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(after["data"]["status"], "failed", "{after}");
        assert!(after["data"]["error"].as_str().unwrap().contains("audit event"), "{after}");
        assert_eq!(exported().await, 1, "lượt quá hạn không được ghi file");
        assert!(actors(&acme, "kernel.tenant_export_requested").await.is_empty());
    })
    .await
    .unwrap();
}

/// Nơi lưu mà `put` file của lượt xuất (`exports/…`) ghi một phần rồi treo (như tải lên chậm): để huỷ đúng lúc lượt
/// xuất đang ghi file. File khác (job lịch) ghi bình thường.
#[derive(Debug, Default)]
struct HangingStorage {
    inner: MemoryStorage,
    writing: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl Storage for HangingStorage {
    async fn put(
        &self,
        key: &str,
        content: autoxide_kernel::unstable::storage::ByteStream,
    ) -> Result<u64, autoxide_kernel::error::Error> {
        if !key.contains("exports/") {
            return self.inner.put(key, content).await;
        }
        self.inner.put_presigned(key, "partial");
        self.writing.notify_one();
        std::future::pending().await
    }

    async fn get(
        &self,
        key: &str,
    ) -> Result<Option<autoxide_kernel::unstable::storage::StoredFile>, autoxide_kernel::error::Error>
    {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), autoxide_kernel::error::Error> {
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, autoxide_kernel::error::Error> {
        self.inner.keys().await
    }
}

/// Huỷ khi lượt xuất đang ghi file: vòng kiểm (2 giây) thấy bị huỷ, bỏ việc ghi, xoá phần file đã ghi; lượt giữ
/// `cancelled`, không có kích thước, job không lỗi (không chạy lại).
#[tokio::test]
async fn huy_luc_luot_xuat_dang_ghi_file() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(HangingStorage::default());
        let shared: Arc<dyn Storage> = storage.clone();
        let app = TestApp::builder(test)
            .provide::<dyn Storage>(shared)
            .tenant("acme")
            .user_in("acme", "owner", 2, &["kernel.data.export"])
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();
        // Job lịch tới hạn ngay lúc đầu: chạy hết trước khi xin, để vòng sau chỉ còn lượt xuất.
        while worker.run_once().await.unwrap() > 0 {}

        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let writing = storage.writing.notified();
        let running = tokio::spawn({
            let worker = app.modules().worker(4).unwrap();
            async move { worker.run_once().await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(30), writing).await.unwrap();
        let exported = async || {
            let keys = storage.inner.keys().await.unwrap();
            keys.into_iter().filter(|key| key.contains("exports/")).collect::<Vec<_>>()
        };
        assert_eq!(exported().await.len(), 1);
        let (_, during) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(during["data"]["status"], "running", "{during}");

        let (status, cancelled) =
            call(&app, Method::POST, &format!("{base}/{id}/cancel"), "owner", None).await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        assert_eq!(cancelled["data"]["status"], "cancelled");
        tokio::time::timeout(std::time::Duration::from_secs(30), running)
            .await
            .expect("lượt xuất phải dừng trong vài giây sau khi bị huỷ")
            .unwrap()
            .unwrap();
        assert!(exported().await.is_empty(), "phần file đã ghi phải bị xoá");
        let (_, after) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(after["data"]["status"], "cancelled", "{after}");
        assert_eq!(after["data"]["size"], Value::Null, "{after}");
        assert_eq!(after["data"]["error"], Value::Null, "{after}");
        // Job đã xong (không lỗi, không hẹn chạy lại): không còn job xuất chưa xong.
        let jobs = Query::select()
            .expr(Expr::col(Alias::new("id")).count())
            .from(Alias::new("kernel_jobs"))
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.export_tenant"))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .to_owned();
        let row = app.database().read().query_one(&jobs).await.unwrap().unwrap();
        assert_eq!(row.try_get_by_index::<i64>(0).unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Tool MCP xuất dữ liệu đòi đúng tập permission như REST và cùng hàm kiểm khách: mỗi người gọi nhận cùng kết quả ở hai
/// đường (người chỉ có `kernel.data.export` chỉ xuất được khách của mình; nhân sự nền tảng chỉ có
/// `kernel.tenants.operate` xuất được khách nền tảng nhưng không xuất khách khác khi chưa vào).
#[tokio::test]
async fn tool_xuat_du_lieu_cung_quyen_voi_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let acme_id = acme.id().to_string();
        // (người gọi, khách đích, mã lỗi mong đợi; None là xin được)
        let cases = [
            ("owner", acme_id.as_str(), None),
            ("stranger", acme_id.as_str(), Some("tenant_not_found")),
            ("ops", acme_id.as_str(), Some("kernel.export_needs_tenant_access")),
            ("ops", "default", None),
        ];
        for (who, tenant, code) in cases {
            let (status, body) = call(
                &app,
                Method::POST,
                &format!("/api/v1/kernel/tenants/{tenant}/exports"),
                who,
                None,
            )
            .await;
            assert_eq!(body["code"].as_str(), code, "REST {who} → {tenant}: {status} {body}");

            let mcp = app.mcp(who).await.unwrap();
            let result = mcp
                .call_tool(autoxide_testkit::tool(
                    "kernel.export_tenant",
                    serde_json::json!({"tenant": tenant}),
                ))
                .await
                .unwrap();
            let shown = format!("{result:?}");
            match code {
                None => assert_ne!(result.is_error, Some(true), "MCP {who} → {tenant}: {shown}"),
                Some(code) => {
                    assert_eq!(result.is_error, Some(true), "MCP {who} → {tenant}: {shown}");
                    assert!(shown.contains(code), "MCP {who} → {tenant}: {shown}");
                }
            }
        }
    })
    .await
    .unwrap();
}

/// Tool danh sách lượt xuất và tạo link tải: cùng trang với REST, cùng chốt khách; link do tool tạo tải được file
/// (agent lấy nội dung lượt xuất qua link, không qua luồng nhị phân).
#[tokio::test]
async fn tool_danh_sach_va_link_tai_cung_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        while worker.run_once().await.unwrap() > 0 {}

        let mcp = app.mcp("owner").await.unwrap();
        let tool_call =
            async |client: &autoxide_testkit::mcp::McpClient, name: &str, arguments: Value| {
                client
                    .call_tool(autoxide_testkit::tool(name, arguments))
                    .await
                    .unwrap()
                    .structured_content
                    .unwrap()
            };
        let listed =
            tool_call(&mcp, "kernel.list_tenant_exports", serde_json::json!({"limit": 5})).await;
        let (_, rest) = call(&app, Method::GET, &format!("{base}?limit=5"), "owner", None).await;
        assert_eq!(listed, rest);
        assert_eq!(listed["data"][0]["status"], "ready", "{listed}");

        let link = tool_call(
            &mcp,
            "kernel.create_tenant_export_link",
            serde_json::json!({"export_id": id}),
        )
        .await;
        let url = link["data"]["url"].as_str().unwrap().to_owned();
        let file = app.get(&url).send().await.unwrap();
        assert_eq!(file.status_code(), StatusCode::OK, "{}", file.text());
        assert!(file.text().lines().count() > 1, "header line, then the records");

        // Agent: link mang toàn bộ dữ liệu của khách nên chờ người duyệt, ở cả hai đường; không link nào được tạo.
        let agent = app.mcp("agent").await.unwrap();
        let held = tool_call(
            &agent,
            "kernel.create_tenant_export_link",
            serde_json::json!({"export_id": id}),
        )
        .await;
        assert_eq!(held["code"], "approval_required", "{held}");
        let (status, pending) =
            call(&app, Method::POST, &format!("{base}/{id}/link"), "agent", None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{pending}");
        // Link do người tạo lúc trước vẫn là link đang dùng.
        let file = app.get(&url).send().await.unwrap();
        assert_eq!(file.status_code(), StatusCode::OK, "{}", file.text());

        // Người khác khách: như REST, không thấy khách này.
        let stranger = app.mcp("stranger").await.unwrap();
        let tenant = acme.id().to_string();
        let refused = tool_call(
            &stranger,
            "kernel.list_tenant_exports",
            serde_json::json!({"tenant": tenant}),
        )
        .await;
        assert_eq!(refused["code"], "tenant_not_found", "{refused}");
        let refused = tool_call(
            &stranger,
            "kernel.create_tenant_export_link",
            serde_json::json!({"tenant": tenant, "export_id": id}),
        )
        .await;
        assert_eq!(refused["code"], "tenant_not_found", "{refused}");
    })
    .await
    .unwrap();
}
