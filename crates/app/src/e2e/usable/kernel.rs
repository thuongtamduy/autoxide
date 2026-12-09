//! Phần của kernel dùng được qua API như quản trị viên thật (cả SQLite và Postgres): module, tag,
//! trường tuỳ biến, ghi chú trên bản ghi, lệnh của agent chờ duyệt bị từ chối, khách mới, xuất dữ
//! liệu, migration của placement, nhật ký request, sandbox. Loại bản ghi cho trường tuỳ biến, ghi chú
//! và sandbox là của module thử [`trial`](super::trial).

use std::sync::Arc;

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::TestDatabase;
use serde_json::json;

use super::kit::{ADMIN_PASSWORD, call_tool, drain, expect, id, owner_of, real_app_with};
use super::trial;

#[tokio::test]
async fn tag_truong_tuy_bien_ghi_chu_va_duyet_lenh_agent() {
    TestDatabase::run(async |test| {
        // Trường tuỳ biến và ghi chú trên bản ghi cần một loại bản ghi khai với kernel: module thử `trial`.
        let store = Arc::new(trial::Store::default());
        let module = trial::module(store.clone());
        let real = real_app_with(test, &[], |builder| builder.multi_tenant().module(module)).await;
        let (app, admin) = (&real.app, real.admin.as_str());

        let modules = expect(app, "GET", "/api/v1/kernel/modules", admin, None, 200).await;
        assert!(modules["data"].as_array().unwrap().iter().any(|module| module["name"] == "notifications"));
        call_tool(app, admin, "kernel.list_modules", json!({})).await;
        call_tool(app, admin, "kernel.get_module", json!({"name": "notifications"})).await;

        let tag = expect(app, "POST", "/api/v1/kernel/tags", admin, Some(json!({"name": "VIP"})), 201).await;
        let tag = format!("/api/v1/kernel/tags/{}", id(&tag));
        let changed = expect(app, "PATCH", &tag, admin, Some(json!({"color": "red"})), 200).await;
        assert_eq!(changed["data"]["color"], "red");
        expect(app, "DELETE", &tag, admin, None, 204).await;

        let field = json!({"target": trial::ITEM, "key": "mood", "data_type": "text", "labels": {"en": "Mood"}});
        let field = expect(app, "POST", "/api/v1/kernel/custom-fields", admin, Some(field), 201).await;
        let field = format!("/api/v1/kernel/custom-fields/{}", id(&field));
        expect(app, "GET", &field, admin, None, 200).await;
        let changed = expect(app, "PATCH", &field, admin, Some(json!({"labels": {"en": "Feeling"}})), 200).await;
        assert_eq!(changed["data"]["labels"]["en"], "Feeling");

        let item = store.add(app.default_tenant().id(), "Hello");
        let notes = format!("/api/v1/kernel/records/{}/{item}/notes", trial::ITEM);
        expect(app, "POST", &notes, admin, Some(json!({"body": "Check the title"})), 201).await;
        let listed = expect(app, "GET", &notes, admin, None, 200).await;
        assert_eq!(listed["data"][0]["body"], "Check the title", "{listed}");

        // Agent (API key loại `agent`) xoá một tài khoản: chưa làm gì, thành yêu cầu duyệt; người duyệt từ chối.
        let account = NewAccount::new("gone@example.com".to_owned(), "Gone".to_owned());
        let tenant = TenantContext::default_on(app.database().clone());
        let user = app.api::<dyn Accounts>().unwrap().create(&tenant, account).await.unwrap();
        let key = json!({"name": "robot", "kind": "agent", "permissions": ["auth.users.read", "auth.users.manage"],
                         "current_password": ADMIN_PASSWORD});
        let key = expect(app, "POST", "/api/v1/auth/api-keys", admin, Some(key), 201).await;
        let secret = key["data"]["key"].as_str().unwrap().to_owned();
        let answer = app
            .delete(&format!("/api/v1/auth/users/{}", user.id))
            .token(&secret)
            .header("idempotency-key", "agent-delete-1")
            .send()
            .await
            .unwrap();
        let pending = answer.json();
        assert_eq!(answer.status_code(), 202, "{pending}");
        let approval = id(&pending);
        let reason = json!({"reason": "Keep this account"});
        let rejected =
            expect(app, "POST", &format!("/api/v1/kernel/approvals/{approval}/reject"), admin, Some(reason), 200).await;
        assert_eq!(rejected["data"]["status"], "rejected");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_moi_xuat_du_lieu_migration_va_nhat_ky_request() {
    TestDatabase::run(async |test| {
        let real =
            real_app_with(test, &[], |builder| builder.multi_tenant().placement("spare")).await;
        let (app, admin) = (&real.app, real.admin.as_str());

        let body = json!({"name": "Shop B", "slug": "shop-b"});
        expect(app, "POST", "/api/v1/kernel/tenants", admin, Some(body), 201).await;
        call_tool(app, admin, "kernel.list_tenants", json!({})).await;
        call_tool(app, admin, "kernel.get_tenant", json!({"tenant": "shop-b"})).await;

        let export = call_tool(app, admin, "kernel.export_tenant", json!({})).await;
        let export_id = export["id"].as_str().unwrap_or_else(|| panic!("{export}")).to_owned();
        call_tool(app, admin, "kernel.get_tenant_export", json!({"export_id": export_id})).await;

        call_tool(app, admin, "kernel.migrate_placements", json!({"dry_run": true})).await;
        let run =
            call_tool(app, admin, "kernel.migrate_placements", json!({"placement": "spare"})).await;
        let run_id = run["id"].as_str().unwrap_or_else(|| panic!("{run}")).to_owned();
        call_tool(app, admin, "kernel.get_migration_run", json!({"id": run_id})).await;

        // Dời khách sang placement khác rồi xem lượt dời.
        app.skip_move_wait().await.unwrap();
        let moved = json!({"tenant": "shop-b", "to": "spare", "dry_run": false});
        let moved = call_tool(app, admin, "kernel.move_tenant", moved).await;
        let move_id = moved["id"].as_str().unwrap_or_else(|| panic!("{moved}")).to_owned();
        let read = json!({"tenant": "shop-b", "move_id": move_id});
        call_tool(app, admin, "kernel.get_tenant_move", read).await;

        call_tool(app, admin, "kernel.request_log", json!({})).await;
        let setting = json!({"name": "mail.connection.smtp.url"});
        call_tool(app, admin, "kernel.test_connection", setting).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sandbox_tao_gia_han_va_dua_ban_ghi_ve_khach_that_bang_tool() {
    TestDatabase::run(async |test| {
        let store = Arc::new(trial::Store::default());
        let module = trial::module(store.clone());
        let real = real_app_with(test, &[], |builder| builder.tenant("shop").module(module)).await;
        let app = &real.app;
        // Sandbox là của một khách thật, không của nền tảng: chủ khách `shop` làm.
        let owner = owner_of(app, "shop").await;
        let admin = owner.as_str();
        let sandbox = call_tool(app, admin, "kernel.create_sandbox", json!({"name": "Try"})).await;
        let sandbox_id = sandbox["id"].as_str().unwrap_or_else(|| panic!("{sandbox}")).to_owned();
        call_tool(app, admin, "kernel.list_sandboxes", json!({})).await;
        call_tool(app, admin, "kernel.extend_sandbox", json!({"id": sandbox_id})).await;
        let kinds = call_tool(app, admin, "kernel.list_promotable", json!({})).await;
        assert!(kinds.to_string().contains(trial::ITEM), "{kinds}");

        // Job sao cấu hình và mở quyền vào sandbox chạy xong thì chủ khách mới vào được.
        drain(app).await;
        // Một bản ghi tạo trong sandbox, rồi đưa về khách thật thành bản nháp.
        let sandbox_tenant =
            autoxide_kernel::tenancy::TenantId::from_uuid(sandbox_id.parse().unwrap());
        let tried = store.add(sandbox_tenant, "Tried item");
        let item = format!("{}:{tried}", trial::ITEM);
        let promoted = call_tool(
            app,
            admin,
            "kernel.promote_sandbox",
            json!({"id": sandbox_id, "items": [item]}),
        )
        .await;
        assert!(promoted.to_string().contains("created_draft"), "{promoted}");
        let shop = app.tenant("shop").await.unwrap().id();
        assert!(
            store
                .items(shop)
                .iter()
                .any(|row| !row.live && row.draft.as_deref() == Some("Tried item"))
        );

        // Trong sandbox: tin nhắn giữ lại thay vì gửi đi. Client MCP vào sandbox bằng header
        // `Autoxide-Tenant` như REST.
        let sandbox_header = axum::http::HeaderValue::from_str(&sandbox_id).unwrap();
        let router = app.router().into_axum().layer(axum::middleware::map_request(
            move |mut request: axum::extract::Request| {
                let value = sandbox_header.clone();
                async move {
                    request.headers_mut().insert("autoxide-tenant", value);
                    request
                }
            },
        ));
        let client = autoxide_testkit::mcp::McpClient::new(
            autoxide_kernel::unstable::http::AppRouter::from_axum(router),
            "/mcp",
            Some(admin),
        );
        let kept = client
            .call_tool(autoxide_testkit::tool("kernel.list_sandbox_messages", json!({})))
            .await
            .unwrap();
        assert_ne!(kept.is_error, Some(true), "{:?}", kept.content);
    })
    .await
    .unwrap();
}
