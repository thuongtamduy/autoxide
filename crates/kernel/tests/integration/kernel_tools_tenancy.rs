//! Tool MCP quản lý khách của nhân sự nền tảng (tạo, sửa, xoá hẳn khách; cấu hình của một khách; placement; lượt
//! migration) gọi đúng service REST dùng, cùng permission, cùng chốt "tài khoản của khách nền tảng"; tool phá huỷ chờ
//! người duyệt khi agent gọi. Chạy trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::TenantSetting;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const COLOR: TenantSetting = TenantSetting::new("demo.color", "Colour of the site.");
const KEY: TenantSetting = TenantSetting::new("demo.key", "Key of the demo partner.").secret();

struct Demo;

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").tenant_settings([COLOR, KEY])
    }
}

const STAFF: [&str; 6] = [
    "kernel.tenants.read",
    "kernel.tenants.manage",
    "kernel.tenants.delete",
    "kernel.tenants.operate",
    "kernel.placements.read",
    "kernel.tenants.relocate",
];

async fn call(client: &McpClient, name: &str, arguments: Value) -> Value {
    client.call_tool(tool(name, arguments)).await.unwrap().structured_content.unwrap()
}

#[tokio::test]
async fn tool_quan_ly_khach_cung_service_va_chot_nhu_rest() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(3), STAFF.map(str::to_owned))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .module(Demo)
            .tenant("shop")
            .user("staff", 1, &STAFF)
            .user_in("shop", "owner", 2, &STAFF)
            .principal("agent", agent)
            .build()
            .await
            .unwrap();
        let staff = app.mcp("staff").await.unwrap();
        let rest = async |uri: &str| app.get(uri).token("staff").send().await.unwrap().json();

        // Tạo, đọc lại qua REST, sửa (tạm khoá).
        let created =
            call(&staff, "kernel.create_tenant", json!({"slug": "acme", "name": "Acme"})).await;
        assert_eq!(created["data"]["slug"], "acme", "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(rest(&format!("/api/v1/kernel/tenants/{id}")).await["data"]["slug"], "acme");
        let updated = call(
            &staff,
            "kernel.update_tenant",
            json!({"tenant": "acme", "status": "suspended", "reason": "Unpaid invoices"}),
        )
        .await;
        assert_eq!(updated["data"]["status"], "suspended", "{updated}");
        // `version` cũ (như `If-Match` cũ của REST): 412, không đổi gì.
        let stale = created["data"]["updated_at"].clone();
        let refused = call(
            &staff,
            "kernel.update_tenant",
            json!({"tenant": "acme", "name": "Late", "version": stale}),
        )
        .await;
        assert_eq!(refused["code"], "precondition_failed", "{refused}");
        // Phiên bản hiện tại: đúng `ETag` REST trả.
        let read =
            app.get(&format!("/api/v1/kernel/tenants/{id}")).token("staff").send().await.unwrap();
        let current = read.header("etag").to_owned();
        let renamed = call(
            &staff,
            "kernel.update_tenant",
            json!({"tenant": "acme", "name": "Acme Ltd", "version": current}),
        )
        .await;
        assert_eq!(renamed["data"]["name"], "Acme Ltd", "{renamed}");
        let invalid =
            call(&staff, "kernel.update_tenant", json!({"tenant": "acme", "status": "gone"})).await;
        assert_eq!(invalid["code"], "validation_failed", "{invalid}");

        // `updated_at` như câu trả lời ghi cũng là phiên bản (tool không có header `ETag`).
        let current = renamed["data"]["updated_at"].clone();
        let renamed = call(
            &staff,
            "kernel.update_tenant",
            json!({"tenant": "acme", "name": "Acme Inc", "version": current}),
        )
        .await;
        assert_eq!(renamed["data"]["name"], "Acme Inc", "{renamed}");

        // Danh sách khách: mọi bộ lọc của REST, cùng kết quả, cùng lỗi.
        for (arguments, query) in [
            (json!({"status": "suspended"}), "status=suspended"),
            (json!({"parent_id": id}), &format!("parent_id={id}")[..]),
            (json!({"read_only": true}), "read_only=true"),
            (json!({"placement_kind": "dedicated"}), "placement_kind=dedicated"),
            (json!({"schema_state": "behind"}), "schema_state=behind"),
            (json!({"subscription_status": "past_due"}), "subscription_status=past_due"),
            (json!({"near_limit": true}), "near_limit=true"),
            (
                json!({"expand": "placement", "limit": 2, "count": true}),
                "expand=placement&limit=2&count=true",
            ),
        ] {
            let listed = call(&staff, "kernel.list_tenants", arguments).await;
            assert_eq!(listed, rest(&format!("/api/v1/kernel/tenants?{query}")).await, "{query}");
            if query.starts_with("status") {
                assert_eq!(listed["data"].as_array().unwrap().len(), 1, "{listed}");
            } else if !query.starts_with("expand") {
                assert_eq!(listed["data"], json!([]), "{query}");
            }
        }
        let wrong =
            call(&staff, "kernel.list_tenants", json!({"status": "gone", "placement_kind": "x"}))
                .await;
        assert_eq!(wrong["errors"].as_array().unwrap().len(), 2, "{wrong}");

        // Cấu hình của một khách: cùng trang với REST; secret thì từ chối (người đặt qua REST).
        let set = call(
            &staff,
            "kernel.set_setting_of_tenant",
            json!({"tenant": "shop", "name": "demo.color", "value": "teal"}),
        )
        .await;
        assert_eq!(set["data"]["value"], "teal", "{set}");
        let listed =
            call(&staff, "kernel.list_settings_of_tenant", json!({"tenant": "shop", "limit": 10}))
                .await;
        assert_eq!(listed, rest("/api/v1/kernel/tenants/shop/settings?limit=10").await);
        let secret = call(
            &staff,
            "kernel.set_setting_of_tenant",
            json!({"tenant": "shop", "name": "demo.key", "value": "s3cret"}),
        )
        .await;
        assert_eq!(secret["code"], "kernel.setting_secret_rest_only", "{secret}");
        let removed = call(
            &staff,
            "kernel.delete_setting_of_tenant",
            json!({"tenant": "shop", "name": "demo.color"}),
        )
        .await;
        assert_eq!(removed["data"]["deleted"], true, "{removed}");

        // Placement và lượt migration: cùng dữ liệu với REST.
        let placements = call(&staff, "kernel.list_placements", json!({"limit": 5})).await;
        assert_eq!(placements, rest("/api/v1/kernel/placements?limit=5").await);
        let runs = call(&staff, "kernel.list_placement_migrations", json!({"limit": 5})).await;
        assert_eq!(runs, rest("/api/v1/kernel/placements/migrations?limit=5").await);

        // Người có đủ permission nhưng ở khách thường: chốt "tài khoản của khách nền tảng" như REST.
        let owner = app.mcp("owner").await.unwrap();
        for (name, arguments) in [
            ("kernel.create_tenant", json!({"slug": "other", "name": "Other"})),
            ("kernel.update_tenant", json!({"tenant": "acme", "name": "X"})),
            ("kernel.list_settings_of_tenant", json!({"tenant": "acme"})),
            ("kernel.list_placements", json!({})),
            ("kernel.erase_tenant", json!({"tenant": "acme", "confirm": "acme", "reason": "x"})),
        ] {
            let refused = call(&owner, name, arguments).await;
            assert_eq!(refused["code"], "tenant_platform_only", "{name}: {refused}");
        }

        // Tool phá huỷ: agent gọi thì chờ người duyệt, không làm gì.
        let agent = app.mcp("agent").await.unwrap();
        let held = call(
            &agent,
            "kernel.erase_tenant",
            json!({"tenant": "acme", "confirm": "acme", "reason": "x"}),
        )
        .await;
        assert_eq!(held["code"], "approval_required", "{held}");
        assert_eq!(
            rest(&format!("/api/v1/kernel/tenants/{id}")).await["data"]["status"],
            "suspended"
        );

        // Xoá hẳn: xác nhận sai thì báo trường, đúng thì xoá.
        let wrong = call(
            &staff,
            "kernel.erase_tenant",
            json!({"tenant": "acme", "confirm": "acm", "reason": "x"}),
        )
        .await;
        assert_eq!(wrong["errors"][0]["field"], "confirm", "{wrong}");
        let erased = call(
            &staff,
            "kernel.erase_tenant",
            json!({"tenant": "acme", "confirm": "acme", "reason": "Closed"}),
        )
        .await;
        assert!(erased.get("code").is_none(), "{erased}");
        assert_eq!(
            rest(&format!("/api/v1/kernel/tenants/{id}")).await["data"]["status"],
            "deleted"
        );
    })
    .await
    .unwrap();
}
