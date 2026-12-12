//! Test các tool MCP bổ sung của `organizations` (loại nút, tổ tiên, cài đặt, nhóm): thành công,
//! thiếu quyền, ngoài phạm vi nhánh, cách ly khách, agent chờ duyệt. Chạy trên cả SQLite và Postgres.

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const ALL: [&str; 7] = [
    "organizations.units.read",
    "organizations.settings.write",
    "organizations.units.write",
    "organizations.units.manage",
    "organizations.types.manage",
    "organizations.groups.manage",
    "organizations.units.read",
];

fn root() -> String {
    root_of(DEFAULT_TENANT).as_uuid().to_string()
}

fn org(id: &str) -> OrgId {
    OrgId::from_uuid(Uuid::parse_str(id).unwrap())
}

/// REST với token `who` (dựng dữ liệu mẫu, kiểm hậu quả).
async fn rest(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/organizations{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (status, body)
}

async fn create(app: &TestApp, who: &str, uri: &str, body: Value) -> String {
    let (status, body) = rest(app, "POST", uri, who, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{uri}: {body}");
    body["data"]["id"].as_str().unwrap_or_default().to_owned()
}

/// Cây mẫu: gốc → R1, R2 → S1 dưới R1.
struct Tree {
    r1: String,
    r2: String,
    s1: String,
}

async fn tree(app: &TestApp, who: &str) -> Tree {
    for (code, name) in [("region", "Region"), ("store", "Store")] {
        let (status, body) =
            rest(app, "POST", "/unit-types", who, Some(json!({"code": code, "name": name}))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let unit = async |parent: &str, kind: &str, name: &str| {
        create(app, who, "/units", json!({"parent_id": parent, "unit_type": kind, "name": name}))
            .await
    };
    let r1 = unit(&root(), "region", "Region North").await;
    let r2 = unit(&root(), "region", "Region South").await;
    let s1 = unit(&r1, "store", "Store One").await;
    Tree { r1, r2, s1 }
}

fn app_builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    TestApp::builder(test)
        .user("admin", 1, &ALL)
        .user("reader", 2, &["organizations.units.read"])
        .module(crate::module())
}

/// Gọi tool; `Some(structured)` khi thành công, `None` khi bị từ chối (tool vắng với người gọi, hay lỗi).
async fn run(client: &McpClient, name: &str, arguments: Value) -> Option<Value> {
    match client.call_tool(tool(name, arguments)).await {
        Ok(result) if result.is_error != Some(true) => result.structured_content,
        _ => None,
    }
}

/// Như `run` nhưng đòi lỗi và trả `code` của nó.
async fn fail(client: &McpClient, name: &str, arguments: Value) -> String {
    let result = client.call_tool(tool(name, arguments)).await.unwrap();
    assert_eq!(result.is_error, Some(true), "{name} phải lỗi");
    result.structured_content.unwrap()["code"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn tool_doc_loai_nut_to_tien_va_nhom() {
    TestDatabase::run(async |test| {
        let app = app_builder(test).build().await.unwrap();
        let tree = tree(&app, "admin").await;
        let group = create(&app, "admin", "/groups", json!({"name": "North stores"})).await;
        let added = rest(
            &app,
            "POST",
            &format!("/groups/{group}/members"),
            "admin",
            Some(json!({"org_ids": [tree.s1, tree.r2]})),
        )
        .await;
        assert_eq!(added.0, StatusCode::OK);
        let client = app.mcp("admin").await.unwrap();

        let ancestors = run(&client, "organizations.list_unit_ancestors", json!({"id": tree.s1}))
            .await
            .unwrap();
        let ids: Vec<&str> = ancestors["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, [tree.r1.as_str(), root().as_str()]);
        let page =
            run(&client, "organizations.list_unit_ancestors", json!({"id": tree.s1, "limit": 1}))
                .await
                .unwrap();
        assert_eq!(page["data"].as_array().unwrap().len(), 1);
        assert!(page["pagination"]["next_cursor"].is_string(), "{page}");

        let types =
            run(&client, "organizations.list_unit_types", json!({"limit": 2})).await.unwrap();
        assert_eq!(types["data"].as_array().unwrap().len(), 2, "{types}");
        assert!(types["pagination"].is_object());

        let catalog =
            run(&client, "organizations.list_available_settings", json!({})).await.unwrap();
        assert!(
            catalog["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["key"] == "organizations.timezone"),
            "{catalog}"
        );

        let found = run(&client, "organizations.get_group", json!({"id": group})).await.unwrap();
        assert_eq!(found["data"]["member_count"], 2, "{found}");
        let members =
            run(&client, "organizations.list_group_members", json!({"id": group, "limit": 1}))
                .await
                .unwrap();
        assert_eq!(members["data"].as_array().unwrap().len(), 1);
        assert!(members["pagination"]["next_cursor"].is_string(), "{members}");
        assert_eq!(
            fail(&client, "organizations.get_group", json!({"id": Uuid::now_v7()})).await,
            "organizations.group_not_found"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_ghi_loai_nut_cai_dat_va_nhom() {
    TestDatabase::run(async |test| {
        let app = app_builder(test).build().await.unwrap();
        let tree = tree(&app, "admin").await;
        let client = app.mcp("admin").await.unwrap();

        // Loại nút: tạo, sửa, xoá (loại đang dùng không xoá được).
        let made = run(
            &client,
            "organizations.create_unit_type",
            json!({"code": "depot", "name": "Depot"}),
        )
        .await
        .unwrap();
        assert_eq!(made["data"]["code"], "depot");
        let renamed = run(
            &client,
            "organizations.update_unit_type",
            json!({"code": "depot", "name": "Depot 2", "description": "Goods"}),
        )
        .await
        .unwrap();
        assert_eq!(renamed["data"]["name"], "Depot 2");
        assert_eq!(
            fail(&client, "organizations.delete_unit_type", json!({"code": "store"})).await,
            "organizations.unit_type_in_use"
        );
        let deleted =
            run(&client, "organizations.delete_unit_type", json!({"code": "depot"})).await.unwrap();
        assert_eq!(deleted["data"]["deleted"], "depot");
        assert_eq!(
            rest(&app, "GET", "/unit-types", "admin", None).await.1["data"]
                .as_array()
                .unwrap()
                .len(),
            3
        );

        // Cài đặt: đặt rồi xoá, như REST.
        let set = run(
            &client,
            "organizations.set_setting",
            json!({"id": tree.s1, "key": "organizations.language", "value": "vi"}),
        )
        .await
        .unwrap();
        assert_eq!(set["data"]["value"], "vi");
        // `null` không còn là cách xoá (xoá cần duyệt với agent): giá trị sai là lỗi như REST.
        assert_eq!(
            fail(
                &client,
                "organizations.set_setting",
                json!({"id": tree.s1, "key": "organizations.language", "value": null})
            )
            .await,
            "organizations.setting_invalid"
        );
        let cleared = run(
            &client,
            "organizations.clear_setting",
            json!({"id": tree.s1, "key": "organizations.language"}),
        )
        .await
        .unwrap();
        assert_eq!(cleared["data"]["inherited"], true, "{cleared}");
        assert_eq!(
            fail(&client, "organizations.clear_setting", json!({"id": tree.s1, "key": "x.y"}))
                .await,
            "organizations.setting_unknown"
        );

        // Nhóm: sửa, xoá.
        let group = create(&app, "admin", "/groups", json!({"name": "Franchise"})).await;
        let updated = run(
            &client,
            "organizations.update_group",
            json!({"id": group, "name": "Franchise 2", "description": "x"}),
        )
        .await
        .unwrap();
        assert_eq!(updated["data"]["name"], "Franchise 2");
        let gone = run(&client, "organizations.delete_group", json!({"id": group})).await.unwrap();
        assert_eq!(gone["data"]["deleted"], group.as_str());
        assert_eq!(
            rest(&app, "GET", &format!("/groups/{group}"), "admin", None).await.0,
            StatusCode::NOT_FOUND
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_thieu_quyen_khong_goi_duoc() {
    TestDatabase::run(async |test| {
        let app = app_builder(test).build().await.unwrap();
        let tree = tree(&app, "admin").await;
        let group = create(&app, "admin", "/groups", json!({"name": "Keep"})).await;
        let client = app.mcp("reader").await.unwrap();
        // Chỉ đọc được; mọi tool ghi vắng hoặc bị từ chối, dữ liệu không đổi.
        assert!(run(&client, "organizations.list_unit_types", json!({})).await.is_some());
        assert!(run(&client, "organizations.list_available_settings", json!({})).await.is_some());
        for (name, arguments) in [
            ("organizations.create_unit_type", json!({"code": "depot", "name": "Depot"})),
            ("organizations.update_unit_type", json!({"code": "store", "name": "X"})),
            ("organizations.delete_unit_type", json!({"code": "store"})),
            (
                "organizations.clear_setting",
                json!({"id": tree.s1, "key": "organizations.language"}),
            ),
            ("organizations.update_group", json!({"id": group, "name": "X"})),
            ("organizations.delete_group", json!({"id": group})),
        ] {
            assert!(run(&client, name, arguments).await.is_none(), "{name}");
        }
        assert_eq!(
            rest(&app, "GET", &format!("/groups/{group}"), "admin", None).await.1["data"]["name"],
            "Keep"
        );
        let types = rest(&app, "GET", "/unit-types", "admin", None).await.1;
        assert_eq!(types["data"].as_array().unwrap().len(), 3, "{types}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_ngoai_pham_vi_nhanh() {
    TestDatabase::run(async |test| {
        let app = app_builder(test).build().await.unwrap();
        let tree = tree(&app, "admin").await;
        // Dựng lại app trên CÙNG database với người chỉ có quyền ở nhánh R1.
        let r1 = org(&tree.r1);
        let app = app_builder(test)
            .member(
                "north",
                3,
                r1,
                &[
                    ("organizations.units.read", Scope::Subtree),
                    ("organizations.settings.write", Scope::Subtree),
                ],
            )
            .build()
            .await
            .unwrap();
        let client = app.mcp("north").await.unwrap();
        // Trong nhánh: được.
        assert!(
            run(&client, "organizations.list_unit_ancestors", json!({"id": tree.s1}))
                .await
                .is_some()
        );
        assert!(
            run(
                &client,
                "organizations.set_setting",
                json!({"id": tree.s1, "key": "organizations.language", "value": "vi"})
            )
            .await
            .is_some()
        );
        // Nhánh R2: không thấy và không ghi được: cùng 404 như REST.
        assert_eq!(
            fail(&client, "organizations.list_unit_ancestors", json!({"id": tree.r2})).await,
            "organizations.unit_not_found"
        );
        for name in ["organizations.set_setting"] {
            assert_eq!(
                fail(
                    &client,
                    name,
                    json!({"id": tree.r2, "key": "organizations.language", "value": "vi"})
                )
                .await,
                "organizations.unit_not_found"
            );
        }
        let (status, body) = rest(
            &app,
            "DELETE",
            &format!("/units/{}/settings/organizations.language", tree.r2),
            "north",
            None,
        )
        .await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("organizations.unit_not_found"))
        );
        // R2 không đổi.
        let r2 = rest(&app, "GET", &format!("/units/{}/settings", tree.r2), "admin", None).await.1;
        let language = r2["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["key"] == "organizations.language")
            .unwrap()
            .clone();
        assert_eq!(language["inherited"], true);
        // Nhóm: số thành viên chỉ đếm trong phạm vi.
        let group = create(&app, "admin", "/groups", json!({"name": "Mixed"})).await;
        rest(
            &app,
            "POST",
            &format!("/groups/{group}/members"),
            "admin",
            Some(json!({"org_ids": [tree.s1, tree.r2]})),
        )
        .await;
        let found = run(&client, "organizations.get_group", json!({"id": group})).await;
        // `north` không có `organizations.units.read` tenant-wide nhưng có ở nhánh: thấy nhóm với số đếm trong phạm vi.
        let found = found.unwrap();
        assert_eq!(
            (found["data"]["member_count"].as_u64(), found["data"]["excluded_org_count"].as_u64()),
            (Some(1), Some(1))
        );
        let members =
            run(&client, "organizations.list_group_members", json!({"id": group})).await.unwrap();
        let listed: Vec<&str> = members["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["org_id"].as_str().unwrap())
            .collect();
        assert_eq!(listed, [tree.s1.as_str()]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_khong_ro_ri_giua_hai_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "boss-a", 1, &ALL)
            .user_in("b", "boss-b", 2, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, _) = rest(
            &app,
            "POST",
            "/unit-types",
            "boss-a",
            Some(json!({"code": "depot", "name": "Depot"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let group = create(&app, "boss-a", "/groups", json!({"name": "Secret"})).await;
        let client = app.mcp("boss-b").await.unwrap();
        let types = run(&client, "organizations.list_unit_types", json!({})).await.unwrap();
        assert!(types["data"].as_array().unwrap().iter().all(|t| t["code"] != "depot"), "{types}");
        for name in [
            "organizations.get_group",
            "organizations.list_group_members",
            "organizations.delete_group",
        ] {
            assert_eq!(
                fail(&client, name, json!({"id": group})).await,
                "organizations.group_not_found",
                "{name}"
            );
        }
        assert_eq!(
            fail(&client, "organizations.update_group", json!({"id": group, "name": "Hijack"}))
                .await,
            "organizations.group_not_found"
        );
        assert_eq!(
            fail(&client, "organizations.delete_unit_type", json!({"code": "depot"})).await,
            "organizations.unit_type_not_found"
        );
        assert_eq!(
            fail(
                &client,
                "organizations.list_unit_ancestors",
                json!({"id": root_of(DEFAULT_TENANT).as_uuid()})
            )
            .await,
            "organizations.unit_not_found"
        );
        // Dữ liệu của khách A nguyên vẹn.
        assert_eq!(
            rest(&app, "GET", &format!("/groups/{group}"), "boss-a", None).await.1["data"]["name"],
            "Secret"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn agent_xoa_phai_cho_duyet() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(7), ALL.map(str::to_owned))
            .via_api_key(Uuid::from_u128(70))
            .with_actor_kind(ActorKind::Agent);
        let app = app_builder(test).principal("robot", robot).build().await.unwrap();
        let tree = tree(&app, "admin").await;
        let group = create(&app, "admin", "/groups", json!({"name": "Keep"})).await;
        let client = app.mcp("robot").await.unwrap();
        for (name, arguments) in [
            ("organizations.delete_unit_type", json!({"code": "store"})),
            ("organizations.delete_group", json!({"id": group})),
            (
                "organizations.clear_setting",
                json!({"id": tree.s1, "key": "organizations.language"}),
            ),
        ] {
            assert_eq!(fail(&client, name, arguments).await, "approval_required", "{name}");
        }
        // Chưa gì bị xoá.
        assert_eq!(
            rest(&app, "GET", &format!("/groups/{group}"), "admin", None).await.0,
            StatusCode::OK
        );
        // Tool không rủi ro vẫn chạy với agent.
        assert!(run(&client, "organizations.list_unit_types", json!({})).await.is_some());
    })
    .await
    .unwrap();
}
