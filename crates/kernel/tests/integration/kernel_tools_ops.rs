//! Tool MCP của tên miền, sandbox và tách / gộp khách: cùng service, cùng permission, cùng lỗi với REST; tool phá huỷ
//! (gỡ tên miền, xoá sandbox, chạy tách / gộp) chờ người duyệt khi agent gọi. Chạy trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const OWNER: [&str; 4] = [
    "kernel.domains.manage",
    "kernel.sandboxes.manage",
    "kernel.sandboxes.read",
    "kernel.relocations.request",
];
const STAFF: [&str; 2] = ["kernel.tenants.read", "kernel.tenants.relocate"];

async fn call(client: &McpClient, name: &str, arguments: Value) -> Value {
    client.call_tool(tool(name, arguments)).await.unwrap().structured_content.unwrap()
}

async fn app(test: &TestDatabase) -> TestApp {
    let agent = |permissions: &[&str]| {
        Principal::new(Uuid::from_u128(9), permissions.iter().map(|p| (*p).to_owned()))
            .with_actor_kind(ActorKind::Agent)
    };
    TestApp::builder(test)
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.platform.test")
        .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
        .tenant("a")
        .tenant("b")
        .user_in("a", "owner-a", 1, &OWNER)
        .user_in("b", "owner-b", 2, &OWNER)
        .principal_in("a", "agent-a", agent(&OWNER))
        .user("staff", 3, &STAFF)
        .principal("agent-staff", agent(&STAFF))
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn go_ten_mien_va_xoa_sandbox_qua_tool() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let owner = app.mcp("owner-a").await.unwrap();
        let added = call(&owner, "kernel.add_domain", json!({"domain": "tool-a.test"})).await;
        let id = added["data"]["id"].as_str().unwrap().to_owned();

        // Agent: chờ người duyệt, tên miền còn nguyên. Khách khác: như không có.
        let agent = app.mcp("agent-a").await.unwrap();
        let held = call(&agent, "kernel.remove_tenant_domain", json!({"id": id})).await;
        assert_eq!(held["code"], "approval_required", "{held}");
        let other = app.mcp("owner-b").await.unwrap();
        let hidden = call(&other, "kernel.remove_tenant_domain", json!({"id": id})).await;
        assert_eq!(hidden["code"], "tenant_domain_not_found", "{hidden}");
        let listed = call(&owner, "kernel.list_domains", json!({})).await;
        assert_eq!(listed["data"][0]["status"], "pending", "{listed}");

        let removed = call(&owner, "kernel.remove_tenant_domain", json!({"id": id})).await;
        assert_eq!(removed["data"]["deleted"], id.as_str(), "{removed}");
        let listed = call(&owner, "kernel.list_domains", json!({})).await;
        let rest = app.get("/api/v1/kernel/domains").token("owner-a").send().await.unwrap().json();
        assert_eq!(listed, rest);
        // Tên miền đã gỡ (`revoked`) không còn trong danh sách.
        assert_eq!(listed["data"], json!([]), "{listed}");
        // Gỡ lại không đổi gì.
        let again = call(&owner, "kernel.remove_tenant_domain", json!({"id": id})).await;
        assert_eq!(again["data"]["deleted"], id.as_str(), "{again}");

        // Sandbox: cùng lỗi với REST; agent chờ duyệt.
        let missing = Uuid::now_v7();
        let refused = call(&owner, "kernel.delete_sandbox", json!({"id": missing})).await;
        let rest = app
            .delete(&format!("/api/v1/kernel/sandboxes/{missing}"))
            .token("owner-a")
            .unchecked()
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(refused["code"], rest["code"], "{refused} {rest}");
        let held = call(&agent, "kernel.delete_sandbox", json!({"id": missing})).await;
        assert_eq!(held["code"], "approval_required", "{held}");

        // Sandbox thật: agent chờ duyệt, người của khách xoá được và danh sách không còn nó.
        let made = call(&owner, "kernel.create_sandbox", json!({"name": "try"})).await;
        let sandbox = made["data"]["id"].as_str().unwrap_or_else(|| panic!("{made}")).to_owned();
        // Xoá chờ việc dựng sandbox chạy xong.
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let held = call(&agent, "kernel.delete_sandbox", json!({"id": sandbox})).await;
        assert_eq!(held["code"], "approval_required", "{held}");
        let deleted = call(&owner, "kernel.delete_sandbox", json!({"id": sandbox})).await;
        assert_eq!(deleted["data"]["deleted"], sandbox.as_str(), "{deleted}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tach_gop_khach_qua_tool() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let staff = app.mcp("staff").await.unwrap();
        let owner = app.mcp("owner-a").await.unwrap();

        // Chạy thử của nhân sự nền tảng: cùng báo cáo với REST, không đổi gì.
        let body = json!({"kind": "merge", "tenant": "a", "into": "b", "reason": "Contract 12"});
        let planned = call(&staff, "kernel.relocate_tenant", body.clone()).await;
        let rest = app
            .post("/api/v1/kernel/relocations")
            .token("staff")
            .json(body)
            .unchecked()
            .send()
            .await;
        let rest = rest.unwrap().json();
        // Kết quả của tool và REST: cùng dữ liệu, hay cùng lỗi (mã và từng trường).
        match rest.get("data") {
            Some(_) => assert_eq!(planned, rest),
            None => {
                assert_eq!(planned["code"], rest["code"], "{planned} {rest}");
                assert_eq!(planned["errors"], rest["errors"], "{planned} {rest}");
            }
        }
        let wrong = call(
            &staff,
            "kernel.relocate_tenant",
            json!({"kind": "swap", "tenant": "a", "reason": "x"}),
        )
        .await;
        assert_eq!(wrong["errors"][0]["field"], "kind", "{wrong}");
        // Chạy thật do agent: chờ người duyệt.
        let agent = app.mcp("agent-staff").await.unwrap();
        let held = call(
            &agent,
            "kernel.relocate_tenant",
            json!({"kind": "merge", "tenant": "a", "into": "b", "reason": "x", "dry_run": false}),
        )
        .await;
        assert_eq!(held["code"], "approval_required", "{held}");
        let missing = Uuid::now_v7();
        let unknown = call(&staff, "kernel.get_relocation", json!({"id": missing})).await;
        let rest = app
            .get(&format!("/api/v1/kernel/relocations/{missing}"))
            .token("staff")
            .unchecked()
            .send()
            .await;
        assert_eq!(unknown["code"], rest.unwrap().json()["code"], "{unknown}");
        // Người của khách thường không chạy tách / gộp.
        // (thiếu `kernel.tenants.read`: tool không có trong danh sách của họ, gọi thì bị từ chối).
        let refused = owner.call_tool(tool("kernel.get_relocation", json!({"id": missing}))).await;
        assert!(refused.is_err(), "{refused:?}");

        // Khách xin gộp: vào hộp việc của nhân sự nền tảng; đọc lại bằng tool.
        let asked = call(
            &owner,
            "kernel.request_relocation",
            json!({"kind": "merge", "into": "b", "under_org": Uuid::now_v7(), "reason": "We merged"}),
        )
        .await;
        let id = asked["data"]["id"].as_str().unwrap_or_else(|| panic!("{asked}")).to_owned();
        assert_eq!(asked["data"]["state"], "requested", "{asked}");
        let got = call(&owner, "kernel.get_relocation_request", json!({"id": id})).await;
        let rest = app
            .get(&format!("/api/v1/kernel/tenant/relocation-requests/{id}"))
            .token("owner-a")
            .send()
            .await;
        assert_eq!(got, rest.unwrap().json());
        // Khách khác không thấy yêu cầu này.
        let other = app.mcp("owner-b").await.unwrap();
        let hidden = call(&other, "kernel.get_relocation_request", json!({"id": id})).await;
        assert!(hidden["code"].is_string(), "{hidden}");
    })
    .await
    .unwrap();
}
