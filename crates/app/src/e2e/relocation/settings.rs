//! Tách / gộp trên chương trình có mọi module (tiếp): cấu hình của khách nhận là của khách nhận. Gộp không mang cài đặt
//! (`kernel_tenant_settings`) hay tài khoản khẩn cấp của khách bị gộp sang, dù khách nhận chưa đặt; kế hoạch nêu tên
//! cài đặt sẽ không sang. Tách thì cài đặt ở lại khách nguồn.

use super::one_row::{insert, values};
use super::*;
use autoxide_kernel::tenancy::OrgId;

/// Cài đặt ghi thẳng; giá trị `sealed:…` là secret như kernel lưu.
async fn set(database: &Database, tenant: Uuid, name: &str, value: &str) {
    let row = vec![
        ("tenant_id", tenant.into()),
        ("name", name.into()),
        ("value", value.into()),
        ("secret", value.starts_with("sealed:").into()),
        ("updated_at", Timestamp::now().into()),
    ];
    insert(database, "kernel_tenant_settings", row).await;
}

/// Cài đặt `name` như khách `a` thấy qua REST: giá trị đã đặt, `None` là đang theo mặc định.
async fn seen(app: &TestApp, name: &str) -> Option<String> {
    let answer = app
        .get("/api/v1/kernel/settings?limit=100")
        .token("owner")
        .header("autoxide-tenant", "a")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 200, "{}", answer.text());
    let body = answer.json();
    let listed = body["data"].as_array().unwrap();
    let setting = listed.iter().find(|setting| setting["name"] == name).unwrap();
    assert_eq!(setting["is_set"], json!(setting["value"].is_string()), "{setting}");
    setting["value"].as_str().map(str::to_owned)
}

/// Khách `a` có nhánh `North`; trả nút của nhánh.
pub(super) async fn branch(app: &TestApp) -> OrgId {
    let answer = app
        .post("/api/v1/organizations/unit-types")
        .token("owner")
        .header("autoxide-tenant", "a")
        .json(json!({"code": "store", "name": "Store"}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 201, "{}", answer.text());
    let root = tenant(app, "a").await.id().as_uuid();
    OrgId::from_uuid(unit(app, root, "North").await)
}

#[tokio::test]
async fn merge_keeps_the_settings_of_the_receiving_tenant() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let north = branch(&app).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        set(&main, root, "auth.step_up_permissions", "notes.write").await;
        set(&main, root, "mail.connection.smtp.url", "sealed:v1:k:c2VjcmV0").await;

        // Tách: chỉ nêu tài khoản đối tác, thứ thiếu là khách mới không gửi và không nhận được gì.
        let planned = super::access::split_plan(&app, north).await;
        let said = super::access::message(&planned, "relocation_connections_left_out");
        assert!(said.ends_with(": mail.connection.smtp.url."), "{said}");
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        let (spare, n) = (moved.database().clone(), moved.id().as_uuid());
        assert_eq!(count(&spare, "kernel_tenant_settings", ("tenant_id", n)).await, 0);
        assert_eq!(seen(&app, "auth.step_up_permissions").await.as_deref(), Some("notes.write"));

        // Khách nhận chưa đặt `auth.step_up`: đang ở mặc định.
        assert_eq!(seen(&app, "auth.step_up").await, None);
        set(&spare, n, "auth.step_up", "false").await;
        set(&spare, n, "auth.step_up_permissions", "files.delete").await;
        set(&spare, n, "mail.connection.smtp.url", "sealed:v1:k:c2VjcmV0").await;

        let merge = RelocationInput::new(RelocationKind::Merge, "a-north", "Comes back.")
            .into(Some("a".to_owned()))
            .under_org(Some(root));
        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(&merge, Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        let warned: Vec<&str> = plan
            .warnings
            .iter()
            .filter(|warning| warning.code == "relocation_settings_left_out")
            .map(|warning| warning.message.as_str())
            .collect();
        quiet_merge(&app, "a-north", "a", OrgId::from_uuid(root)).await;
        assert_eq!(seen(&app, "auth.step_up").await, None);
        assert_eq!(seen(&app, "auth.step_up_permissions").await.as_deref(), Some("notes.write"));
        assert_eq!(count(&spare, "kernel_tenant_settings", ("tenant_id", n)).await, 0);
        // Tên, không bao giờ giá trị.
        assert_eq!(warned.len(), 1, "{:?}", plan.warnings);
        let names = ": auth.step_up, auth.step_up_permissions, mail.connection.smtp.url.";
        assert!(warned[0].ends_with(names), "{warned:?}");
        for value in ["files.delete", "sealed:"] {
            assert!(!format!("{plan:?}").contains(value), "{plan:?}");
        }
        assert_eq!(count(&main, "kernel_tenant_settings", ("tenant_id", root)).await, 2);
    })
    .await
    .unwrap();
}

/// Tài khoản khẩn cấp do từng khách chỉ định: gộp không đưa của khách bị gộp sang, của khách nhận giữ nguyên.
#[tokio::test]
async fn merge_brings_no_emergency_account() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let north = branch(&app).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        let mark = async |database: &Database, tenant: Uuid| {
            let user = Uuid::now_v7();
            let row = vec![
                ("id", Uuid::now_v7().into()),
                ("tenant_id", tenant.into()),
                ("user_id", user.into()),
                ("created_at", Timestamp::now().into()),
            ];
            insert(database, "auth_emergency_accounts", row).await;
            user
        };
        let own = mark(&main, root).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        let spare = moved.database().clone();
        let n = moved.id().as_uuid();
        assert_eq!(count(&spare, "auth_emergency_accounts", ("tenant_id", n)).await, 0);
        mark(&spare, n).await;
        quiet_merge(&app, "a-north", "a", OrgId::from_uuid(root)).await;
        assert_eq!(values::<Uuid>(&main, "auth_emergency_accounts", "user_id", root).await, [own]);
        assert_eq!(count(&spare, "auth_emergency_accounts", ("tenant_id", n)).await, 0);
    })
    .await
    .unwrap();
}
