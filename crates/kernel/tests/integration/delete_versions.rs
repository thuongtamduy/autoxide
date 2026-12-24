//! Lệnh xoá của kernel (gói, gói của khách, cài đặt) nhận phiên bản đã đọc: `If-Match` ở REST, `version` ở MCP. Bản ghi đổi
//! sau lúc đọc thì 412, không xoá; agent xin duyệt phải nêu phiên bản và lệnh đã duyệt chỉ xoá đúng bản đó. Chạy trên cả
//! SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::TenantSetting;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, TestResponse, tool};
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

const STAFF: [&str; 5] = [
    "kernel.plans.read",
    "kernel.plans.manage",
    "kernel.settings.manage",
    "kernel.tenants.read",
    "kernel.tenants.manage",
];

async fn app(test: &TestDatabase) -> TestApp {
    let robot = Principal::new(Uuid::from_u128(1), STAFF.map(str::to_owned))
        .via_api_key(Uuid::from_u128(10))
        .with_actor_kind(ActorKind::Agent);
    TestApp::builder(test)
        .module(Demo)
        .tenant("acme")
        .user("staff", 2, &STAFF)
        .principal("robot", robot)
        .build()
        .await
        .unwrap()
}

/// Gọi `method path` (dưới `/api/v1/kernel`) bằng `token`; `headers` thêm vào.
async fn send(
    app: &TestApp,
    token: &str,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> TestResponse {
    let mut request = app.request(method, &format!("/api/v1/kernel{path}")).token(token);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    request.send().await.unwrap()
}

async fn put(app: &TestApp, path: &str, body: Value) -> Value {
    let answer = send(app, "staff", Method::PUT, path, &[], Some(body)).await;
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"].clone()
}

async fn delete(app: &TestApp, path: &str, version: Option<&str>) -> TestResponse {
    let headers: Vec<_> = version.map(|version| ("If-Match", version)).into_iter().collect();
    send(app, "staff", Method::DELETE, path, &headers, None).await
}

fn stale(answer: &TestResponse) {
    assert_eq!(answer.status_code(), StatusCode::PRECONDITION_FAILED, "{}", answer.text());
    assert_eq!(answer.json()["code"], "precondition_failed");
}

/// Dòng của cài đặt `name` trong danh sách ở `path`.
async fn setting(app: &TestApp, path: &str, name: &str) -> Value {
    let listed = send(app, "staff", Method::GET, path, &[], None).await.json();
    listed["data"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap().clone()
}

async fn create_plan(app: &TestApp, code: &str, is_default: bool) {
    let body = json!({"code": code, "name": code, "is_default": is_default});
    let answer = send(app, "staff", Method::POST, "/plans", &[], Some(body)).await;
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
}

async fn plan_etag(app: &TestApp, code: &str) -> String {
    let path = format!("/plans/{code}");
    send(app, "staff", Method::GET, &path, &[], None).await.header("etag").to_owned()
}

#[tokio::test]
async fn cai_dat_chi_bi_bo_dung_ban_da_doc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for (list, name) in [
            ("/settings", "demo.color"),
            ("/tenants/acme/settings", "demo.color"),
            ("/tenants/acme/settings", "demo.key"),
        ] {
            let path = format!("{list}/{name}");
            assert_eq!(setting(&app, list, name).await["version"], Value::Null);
            let old = put(&app, &path, json!({"value": "teal"})).await["version"].clone();
            assert_eq!(setting(&app, list, name).await["version"], old, "the list gives it too");
            let new = put(&app, &path, json!({"value": "navy"})).await["version"].clone();
            assert_ne!(old, new);
            let refused = delete(&app, &path, old.as_str()).await;
            stale(&refused);
            // Bản hiện tại đi kèm, giá trị bí mật vẫn không lộ.
            let current = refused.json()["current"].clone();
            assert_eq!(current["version"], new, "{current}");
            assert_eq!(refused.header("etag"), new.as_str().unwrap());
            let secret = name == "demo.key";
            assert_eq!(current["value"], if secret { Value::Null } else { json!("navy") });
            assert!(!refused.text().contains("sealed"), "{}", refused.text());
            assert_eq!(setting(&app, list, name).await["is_set"], true);

            assert_eq!(
                delete(&app, &path, new.as_str()).await.status_code(),
                StatusCode::NO_CONTENT
            );
            // Đã bỏ rồi: nêu bản cũ thì báo, không nêu thì không đổi gì như trước.
            stale(&delete(&app, &path, new.as_str()).await);
            assert_eq!(delete(&app, &path, None).await.status_code(), StatusCode::NO_CONTENT);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn goi_va_goi_cua_khach_chi_bi_xoa_dung_ban_da_doc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        create_plan(&app, "basic", true).await;
        let old = plan_etag(&app, "basic").await;
        // Gói khác thành mặc định: gói này cũng đổi (không còn mặc định), nên phiên bản đổi.
        create_plan(&app, "pro", true).await;
        let refused = delete(&app, "/plans/basic", Some(&old)).await;
        stale(&refused);
        assert_eq!(refused.json()["current"]["is_default"], false);
        let new = plan_etag(&app, "basic").await;
        assert_ne!(old, new);
        assert_eq!(refused.header("etag"), new);

        // Gói của khách: phiên bản của lần gán, không đổi theo lượng dùng; khách theo gói mặc định thì không có.
        let status =
            async || send(&app, "staff", Method::GET, "/tenants/acme/plan", &[], None).await;
        assert_eq!(status().await.json()["data"]["version"], Value::Null);
        assert_eq!(status().await.json()["data"]["source"], "default");
        let first =
            put(&app, "/tenants/acme/plan", json!({"plan": "basic"})).await["version"].clone();
        let answer = status().await;
        assert_eq!(answer.json()["data"]["version"], first);
        assert!(!answer.has_header("etag"), "usage changes without the assignment changing");
        let second =
            put(&app, "/tenants/acme/plan", json!({"plan": "pro"})).await["version"].clone();
        stale(&delete(&app, "/tenants/acme/plan", first.as_str()).await);
        assert_eq!(status().await.json()["data"]["plan"]["code"], "pro");
        let gone = delete(&app, "/tenants/acme/plan", second.as_str()).await;
        assert_eq!(gone.status_code(), StatusCode::NO_CONTENT, "{}", gone.text());
        stale(&delete(&app, "/tenants/acme/plan", second.as_str()).await);
        assert_eq!(
            delete(&app, "/tenants/acme/plan", None).await.status_code(),
            StatusCode::NO_CONTENT
        );

        let gone = delete(&app, "/plans/basic", Some(&new)).await;
        assert_eq!(gone.status_code(), StatusCode::NO_CONTENT, "{}", gone.text());
        assert_eq!(delete(&app, "/plans/basic", None).await.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Sửa và xoá cùng một phiên bản cùng lúc: đúng một bên thắng, bên kia được báo.
#[tokio::test]
async fn sua_va_xoa_goi_cung_luc_dung_mot_ben_thang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..6 {
            let code = format!("p{round}");
            create_plan(&app, &code, false).await;
            let (path, seen) = (format!("/plans/{code}"), plan_etag(&app, &code).await);
            let headers = [("If-Match", seen.as_str())];
            let change = Some(json!({"name": "Changed"}));
            let (changed, deleted) = tokio::join!(
                send(&app, "staff", Method::PATCH, &path, &headers, change),
                delete(&app, &path, Some(&seen)),
            );
            let left = send(&app, "staff", Method::GET, &path, &[], None).await;
            if changed.status_code() == StatusCode::OK {
                stale(&deleted);
                assert_eq!(left.json()["data"]["name"], "Changed");
            } else {
                assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT, "{}", deleted.text());
                assert_eq!(left.status_code(), StatusCode::NOT_FOUND);
            }
        }
    })
    .await
    .unwrap();
}

/// Agent xin bỏ cài đặt: phải nêu phiên bản, và lệnh đã duyệt không bỏ giá trị người khác vừa đặt.
#[tokio::test]
async fn agent_xin_xoa_gan_voi_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        create_plan(&app, "basic", false).await;
        put(&app, "/tenants/acme/plan", json!({"plan": "basic"})).await;
        for path in [
            "/plans/basic",
            "/tenants/acme/plan",
            "/settings/demo.color",
            "/tenants/acme/settings/demo.color",
        ] {
            let bare = send(&app, "robot", Method::DELETE, path, &[], None).await;
            assert_eq!(
                bare.status_code(),
                StatusCode::PRECONDITION_REQUIRED,
                "{path}: {}",
                bare.text()
            );
            assert_eq!(bare.json()["code"], "kernel.approval_version_required");
        }

        let path = "/tenants/acme/settings/demo.color";
        let seen = put(&app, path, json!({"value": "teal"})).await["version"].clone();
        let ask = [("If-Match", seen.as_str().unwrap())];
        let asked = send(&app, "robot", Method::DELETE, path, &ask, None).await;
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        let request = asked.json()["data"].clone();
        assert_eq!(request["details"]["fields"][0]["name"], "@if_match", "{request}");
        let id = request["id"].as_str().unwrap().to_owned();
        let approve = format!("/approvals/{id}/approve");
        let approved = send(&app, "staff", Method::POST, &approve, &[], None).await;
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
        put(&app, path, json!({"value": "navy"})).await;
        let run = [ask[0], ("Autoxide-Approval", id.as_str())];
        let late = send(&app, "robot", Method::DELETE, path, &run, None).await;
        assert_eq!(late.status_code(), StatusCode::PRECONDITION_FAILED, "{}", late.text());
        assert_eq!(late.json()["code"], "kernel.approval_outdated");
        assert_eq!(setting(&app, "/tenants/acme/settings", "demo.color").await["value"], "navy");
    })
    .await
    .unwrap();
}

async fn call(client: &McpClient, name: &str, arguments: Value) -> Value {
    client.call_tool(tool(name, arguments)).await.unwrap().structured_content.unwrap()
}

/// Tool cùng việc nhận `version`: chuỗi `version` / `ETag`, hay `updated_at` như câu trả lời ghi.
#[tokio::test]
async fn tool_nhan_version_nhu_if_match() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        create_plan(&app, "basic", false).await;
        let staff = app.mcp("staff").await.unwrap();
        let read = call(&staff, "kernel.get_plan", json!({"plan": "basic"})).await;
        let old = read["data"]["updated_at"].clone();
        let change = json!({"plan": "basic", "name": "Basic", "version": old});
        let changed = call(&staff, "kernel.update_plan", change.clone()).await;
        assert_eq!(changed["data"]["name"], "Basic", "{changed}");
        let refused = call(&staff, "kernel.update_plan", change).await;
        assert_eq!(refused["code"], "precondition_failed", "{refused}");
        let refused =
            call(&staff, "kernel.delete_plan", json!({"plan": "basic", "version": old})).await;
        assert_eq!(refused["code"], "precondition_failed", "{refused}");

        let assign = json!({"tenant": "acme", "plan": "basic"});
        let first =
            call(&staff, "kernel.set_tenant_plan", assign.clone()).await["data"]["version"].clone();
        let second =
            call(&staff, "kernel.set_tenant_plan", assign).await["data"]["version"].clone();
        let take_off = |version: &Value| json!({"tenant": "acme", "version": version});
        let refused = call(&staff, "kernel.remove_tenant_plan", take_off(&first)).await;
        assert_eq!(refused["code"], "precondition_failed", "{refused}");
        let removed = call(&staff, "kernel.remove_tenant_plan", take_off(&second)).await;
        assert_eq!(removed["data"]["version"], Value::Null, "{removed}");
        let now = changed["data"]["updated_at"].clone();
        let deleted =
            call(&staff, "kernel.delete_plan", json!({"plan": "basic", "version": now})).await;
        assert!(deleted.get("code").is_none(), "{deleted}");

        for (set, remove, tenant) in [
            ("kernel.set_setting", "kernel.delete_setting", None),
            ("kernel.set_setting_of_tenant", "kernel.delete_setting_of_tenant", Some("acme")),
        ] {
            let with = |more: Value| {
                let mut arguments = json!({"name": "demo.color"});
                let object = arguments.as_object_mut().unwrap();
                object.extend(more.as_object().unwrap().clone());
                object.extend(tenant.map(|tenant| ("tenant".to_owned(), json!(tenant))));
                arguments
            };
            let old = call(&staff, set, with(json!({"value": "teal"}))).await["data"].clone();
            let new = call(&staff, set, with(json!({"value": "navy"}))).await["data"].clone();
            let refused = call(&staff, remove, with(json!({"version": old["version"]}))).await;
            assert_eq!(refused["code"], "precondition_failed", "{refused}");
            let removed = call(&staff, remove, with(json!({"version": new["version"]}))).await;
            assert_eq!(removed["data"]["deleted"], true, "{removed}");
        }
        staff.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
