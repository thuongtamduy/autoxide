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

/// Lệnh thật của agent chờ duyệt: đóng yêu cầu về dữ liệu cá nhân (`privacy`, luật đặt hạn nên có dấu) duyệt và chạy được khi
/// khách chỉ đọc; xoá kiểu đơn vị (`organizations`, không dấu) thì chưa, và còn nguyên để duyệt sau.
#[tokio::test]
async fn duyet_lenh_cua_agent_khi_khach_chi_doc() {
    use autoxide_kernel::access::{ActorKind, Principal};

    const HOLDS: [&str; 6] = [
        "privacy.consents.record",
        "privacy.requests.read",
        "privacy.requests.manage",
        "privacy.requests.export",
        "organizations.units.read",
        "organizations.types.manage",
    ];
    TestDatabase::run(async |test| {
        let person = |id| Principal::new(uuid::Uuid::from_u128(id), HOLDS.map(str::to_owned));
        let agent =
            person(5).via_api_key(uuid::Uuid::from_u128(50)).with_actor_kind(ActorKind::Agent);
        let mut builder = TestApp::builder(test)
            .tenant("acme")
            .principal_in("acme", "boss", person(4))
            .principal_in("acme", "agent", agent);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let guest = json!({"kind": "email", "value": "walk.in@example.com"});
        let resolve = "/api/v1/privacy/subjects/resolve";
        let (status, guest) = call(&app, Method::POST, resolve, "boss", Some(guest)).await;
        assert_eq!(status, StatusCode::OK, "{guest}");
        let asked = json!({"user_id": guest["data"]["id"], "kind": "access", "channel": "paper"});
        let requests = "/api/v1/privacy/requests";
        let (status, asked) = call(&app, Method::POST, requests, "boss", Some(asked)).await;
        assert_eq!(status, StatusCode::CREATED, "{asked}");
        let request = format!("{requests}/{}", asked["data"]["id"].as_str().unwrap());
        let types = "/api/v1/organizations/unit-types";
        let (status, made) =
            call(&app, Method::POST, types, "boss", Some(unit_type("store"))).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let store = format!("{types}/store");
        let version = async |uri: &str| {
            let answer = app.get(uri).token("agent").send().await.unwrap();
            assert!(answer.has_header("etag"), "{}", answer.text());
            answer.header("etag").to_owned()
        };
        let (request_version, store_version) = (version(&request).await, version(&store).await);

        // Lệnh của agent: đóng yêu cầu, và xoá kiểu đơn vị.
        let close = async |approval: Option<&str>| {
            let command = app.post(&format!("{request}/close")).token("agent");
            let command = command.header("if-match", &request_version);
            let command = command.json(json!({"outcome": "completed", "resolution": "Sent."}));
            answered(command, approval).await
        };
        let remove = async |approval: Option<&str>| {
            let command = app.delete(&store).token("agent").header("if-match", &store_version);
            answered(command, approval).await
        };
        let mut ids = Vec::new();
        for (status, waits) in [close(None).await, remove(None).await] {
            assert_eq!(status, StatusCode::ACCEPTED, "{waits}");
            ids.push(waits["data"]["id"].as_str().unwrap().to_owned());
        }
        let [marked, ordinary] = ids.as_slice() else { panic!("{ids:?}") };

        app.set_read_only("acme", true).await.unwrap();
        let approve = async |id: &str| {
            let path = format!("/api/v1/kernel/approvals/{id}/approve");
            call(&app, Method::POST, &path, "boss", None).await
        };
        let (status, answer) = approve(ordinary).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        assert_eq!(answer["code"], "tenant_read_only");
        let (status, answer) = approve(marked).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, closed) = close(Some(marked)).await;
        assert_eq!(status, StatusCode::OK, "{closed}");

        app.set_read_only("acme", false).await.unwrap();
        let (status, answer) = approve(ordinary).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, removed) = remove(Some(ordinary)).await;
        assert!(status.is_success(), "{status} {removed}");
    })
    .await
    .unwrap();
}

/// Gửi `command`, kèm lượt đã duyệt `approval` nếu có.
async fn answered(
    command: autoxide_testkit::TestRequest<'_>,
    approval: Option<&str>,
) -> (StatusCode, Value) {
    let command = match approval {
        Some(id) => command.header("Autoxide-Approval", id),
        None => command,
    };
    let answer = command.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}
