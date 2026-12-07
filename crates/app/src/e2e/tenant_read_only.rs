//! Khách chỉ đọc với module thật (`organizations`): đọc được, mọi lệnh ghi qua REST và MCP nhận `tenant_read_only`,
//! khách khác không bị ảnh hưởng, gỡ cờ thì ghi lại được. Cờ do kernel đọc từ sổ khách khi dựng ngữ cảnh của request;
//! module không có cách gỡ nó (`TenantContext::with_read_only` chỉ có với feature `testing`, luật `tenant-context`).
//! Chạy trên cả SQLite và Postgres.

use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

const WRITER: [&str; 3] =
    ["organizations.units.read", "organizations.units.write", "organizations.types.manage"];

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-read-only-{}", uuid::Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .user("ops", 1, &["kernel.tenants.read", "kernel.tenants.manage"])
        .tenant("acme")
        .user_in("acme", "owner", 2, &WRITER)
        .tenant("beta")
        .user_in("beta", "other", 3, &WRITER);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, uri).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

fn unit_type(code: &str) -> Value {
    json!({"code": code, "name": code})
}

#[tokio::test]
async fn khach_chi_doc_bi_chan_ghi_qua_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let types = "/api/v1/organizations/unit-types";
        let (status, body) =
            call(&app, Method::POST, types, "owner", Some(unit_type("store"))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        let acme = app.tenant("acme").await.unwrap().id();
        let tenant = format!("/api/v1/kernel/tenants/{acme}");
        let (status, body) =
            call(&app, Method::PATCH, &tenant, "ops", Some(json!({"read_only": true}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // REST: đọc được, ghi bị chặn.
        let (status, listed) = call(&app, Method::GET, types, "owner", None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let (status, refused) =
            call(&app, Method::POST, types, "owner", Some(unit_type("warehouse"))).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("tenant_read_only"))
        );

        // MCP: tool đọc chạy, tool ghi nhận cùng lỗi.
        let client = app.mcp("owner").await.unwrap();
        let units = client.call_tool(tool("organizations.list_units", json!({}))).await.unwrap();
        assert_ne!(units.is_error, Some(true), "{:?}", units.structured_content);
        let created = client
            .call_tool(tool("organizations.create_unit", json!({"type": "store", "name": "Shop"})))
            .await
            .unwrap();
        assert_eq!(created.is_error, Some(true));
        assert_eq!(created.structured_content.unwrap()["code"], "tenant_read_only");
        client.cancel().await.unwrap();

        // Khách khác ghi bình thường.
        let (status, body) =
            call(&app, Method::POST, types, "other", Some(unit_type("store"))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        // Gỡ cờ: ghi lại được, kiểu không ghi lúc bị chặn thì không có.
        let (status, _) =
            call(&app, Method::PATCH, &tenant, "ops", Some(json!({"read_only": false}))).await;
        assert_eq!(status, StatusCode::OK);
        let (status, listed) = call(&app, Method::GET, types, "owner", None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let codes: Vec<&str> = listed["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["code"].as_str())
            .collect();
        // `tenant`: kiểu của nút gốc, có sẵn; `warehouse` bị chặn lúc chỉ đọc nên không có.
        assert_eq!(codes, ["store", "tenant"], "{listed}");
        let (status, units) =
            call(&app, Method::GET, "/api/v1/organizations/units", "owner", None).await;
        assert_eq!(status, StatusCode::OK, "{units}");
        assert!(!units.to_string().contains("\"Shop\""), "{units}");
        let (status, body) =
            call(&app, Method::POST, types, "owner", Some(unit_type("warehouse"))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    })
    .await
    .unwrap();
}
