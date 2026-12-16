//! Endpoint MCP qua HTTP, gọi bằng client MCP của testkit (`autoxide_testkit::mcp`, nói đặc tả 2026-07-28): liệt kê và gọi tool theo
//! permission, lỗi của tool, xác thực.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::http;
use autoxide_kernel::http::Validate;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::Module;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig, HttpConfig};
use autoxide_kernel::unstable::http::MCP_PATH;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::mcp::{CallToolRequestParams, McpClient};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde::Deserialize;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use utoipa::ToSchema;
use uuid::Uuid;

const NOTES_WRITE: Permission = Permission::new("notes.write", "Write notes.");
/// Permission cần THÊM của tool `notes.purge_notes` (`also_requires`); cần xác nhận lại (Destructive).
const NOTES_PURGE: Permission = Permission::new("notes.purge", "Purge notes.")
    .with_risk(autoxide_kernel::access::Risk::Destructive);

/// Two numbers to add.
#[derive(Deserialize, Validate, ToSchema)]
struct AddInput {
    /// The first number, 0 to 100.
    #[validate(range(min = 0, max = 100))]
    a: i64,
    b: i64,
}

struct Notes;

impl Module for Notes {
    fn manifest(&self) -> Manifest {
        Manifest::new("notes", "").permissions([NOTES_WRITE, NOTES_PURGE]).deprecations([
            http::Deprecation::tool("who", "2026-11-01").sunset("2027-05-01").successor("whoami"),
        ])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.tools({
            vec![
                Tool::new(
                    "whoami",
                    "Tell who is calling.",
                    |_: TenantContext, principal: Principal, _: NoInput| async move {
                        Ok(json!({ "user_id": principal.user_id() }))
                    },
                )
                .read_only(),
                Tool::new(
                    "add",
                    "Add two numbers.",
                    |_: TenantContext, _: Principal, input: AddInput| async move {
                        if input.b == 13 {
                            return Err(Error::conflict("notes.unlucky", "13 is not allowed."));
                        }
                        Ok(input.a + input.b)
                    },
                )
                .requires(NOTES_WRITE),
                Tool::new(
                    "issue_key",
                    "Issue a secret.",
                    |_: TenantContext, _: Principal, _: NoInput| async move {
                        Ok(json!({ "key": "secret-once" }))
                    },
                )
                .returns_secret(),
                // Cần `notes.write` VÀ `notes.purge`: `writer` (chỉ `notes.write`) không thấy.
                Tool::new(
                    "purge_notes",
                    "Purge every note.",
                    |_: TenantContext, _: Principal, _: NoInput| async move {
                        Ok(json!({ "purged": true }))
                    },
                )
                .requires(NOTES_WRITE)
                .also_requires(NOTES_PURGE),
                // Tool cũ, deprecated, thay bằng `whoami`.
                Tool::new(
                    "who",
                    "Tell who is calling.",
                    |_: TenantContext, principal: Principal, _: NoInput| async move {
                        Ok(json!({ "user_id": principal.user_id() }))
                    },
                )
                .read_only(),
            ]
        })?;
        Ok(())
    }
}

/// `Bearer writer` có `notes.write`; `Bearer reader` không có permission nào; còn lại
/// là token sai.
struct FakeAuthenticator;

#[async_trait::async_trait]
impl Authenticator for FakeAuthenticator {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        _: &autoxide_kernel::unstable::tenancy::TenantHint,
    ) -> Result<Principal, Error> {
        match authorization {
            Some("Bearer writer") => Ok(Principal::new(Uuid::nil(), ["notes.write".to_owned()])),
            Some("Bearer reader") => Ok(Principal::new(Uuid::max(), [])),
            // Có cả `notes.write` và `notes.purge`; `purger` vừa đăng nhập, `stale_purger` đăng nhập 20 phút trước
            // (cửa sổ xác nhận lại 15 phút) và `purge_only` thiếu `notes.write`.
            Some("Bearer purger" | "Bearer stale_purger") => {
                let minutes = if authorization == Some("Bearer purger") { 0 } else { 20 };
                let at = autoxide_kernel::time::Timestamp::now()
                    - jiff::SignedDuration::from_mins(minutes);
                Ok(Principal::new(
                    Uuid::nil(),
                    ["notes.write".to_owned(), "notes.purge".to_owned()],
                )
                .with_step_up(autoxide_kernel::unstable::access::StepUp::new(
                    Some(at),
                    jiff::SignedDuration::from_mins(15),
                )))
            }
            Some("Bearer purge_only") => {
                Ok(Principal::new(Uuid::nil(), ["notes.purge".to_owned()]))
            }
            _ => Err(Error::unauthenticated("invalid_token", "The token is not valid.")),
        }
    }
}

/// App chỉ có endpoint MCP; khách của request là khách mặc định trên database của test.
async fn router(test: &TestDatabase) -> axum::Router {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = HttpConfig::read(&mut reader);
    let database = DatabaseConfig::read(&mut reader);
    let (config, database) = reader
        .finish(config.and_then(|config| database.map(|database| (config, database))))
        .unwrap()
        .0;
    let database = Database::connect(&database).await.unwrap();
    let mut modules = Modules::new(vec![Box::new(Notes)]).unwrap();
    modules.start(&database).unwrap();
    let extras = autoxide_kernel::unstable::http::Extras::default()
        .authenticator(Some(Arc::new(FakeAuthenticator)))
        .tools(modules.tools().unwrap())
        .tenancy(DatabaseRegistry::single(database));
    autoxide_kernel::unstable::http::build(
        &config,
        autoxide_kernel::http::Routes::new(),
        Vec::new(),
        extras,
    )
    .router
    .into_axum()
}

/// Router của app và đường dẫn MCP (`url.at("/notes")`: endpoint riêng của một module). Client của
/// testkit gửi request thẳng vào router, không cần mở cổng TCP.
#[derive(Clone)]
struct Endpoint {
    router: axum::Router,
    path: String,
}

impl Endpoint {
    fn at(&self, suffix: &str) -> Endpoint {
        Endpoint { router: self.router.clone(), path: format!("{}{suffix}", self.path) }
    }
}

async fn serve(test: &TestDatabase) -> Endpoint {
    Endpoint { router: router(test).await, path: MCP_PATH.to_owned() }
}

async fn client(endpoint: &Endpoint, token: &str) -> McpClient {
    McpClient::new(
        autoxide_kernel::unstable::http::AppRouter::from_axum(endpoint.router.clone()),
        &endpoint.path,
        Some(token),
    )
}

fn arguments(value: Value) -> serde_json::Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => panic!("arguments must be an object"),
    }
}

#[tokio::test]
async fn chi_liet_ke_va_goi_duoc_tool_co_permission() {
    TestDatabase::run(async |test| {
        let url = serve(test).await;
        let writer = client(&url, "writer").await;
        let reader = client(&url, "reader").await;

        let names = |tools: Vec<autoxide_testkit::mcp::Tool>| -> Vec<String> {
            tools.into_iter().map(|tool| tool.name).collect()
        };
        let tools = writer.list_all_tools().await.unwrap();
        let add = tools.iter().find(|tool| tool.name == "notes.add").unwrap();
        assert!(
            add.description.as_deref().unwrap().ends_with("Requires permission `notes.write`.")
        );
        assert_eq!(add.input_schema["properties"]["a"]["type"], "integer");
        assert_eq!(
            names(tools),
            [
                "kernel.navigation",
                "kernel.get_record_activity",
                "kernel.list_record_types",
                "kernel.list_work",
                "kernel.count_work",
                "kernel.find_records",
                "kernel.current_tenant",
                "kernel.list_my_feature_flags",
                "kernel.list_importers",
                "kernel.create_import",
                "kernel.list_imports",
                "kernel.get_import",
                "kernel.cancel_import",
                "kernel.list_import_errors",
                "kernel.list_jobs",
                "kernel.get_job",
                "kernel.list_approvals",
                "kernel.get_approval",
                "kernel.decide_approval",
                "notes.whoami",
                "notes.add",
                "notes.issue_key",
                "notes.who"
            ]
        );
        assert_eq!(
            names(reader.list_all_tools().await.unwrap()),
            [
                "kernel.navigation",
                "kernel.get_record_activity",
                "kernel.list_record_types",
                "kernel.list_work",
                "kernel.count_work",
                "kernel.find_records",
                "kernel.current_tenant",
                "kernel.list_my_feature_flags",
                "kernel.list_importers",
                "kernel.create_import",
                "kernel.list_imports",
                "kernel.get_import",
                "kernel.cancel_import",
                "kernel.list_import_errors",
                "kernel.list_jobs",
                "kernel.get_job",
                "kernel.list_approvals",
                "kernel.get_approval",
                "kernel.decide_approval",
                "notes.whoami",
                "notes.issue_key",
                "notes.who"
            ]
        );

        let call = CallToolRequestParams::new("notes.add")
            .with_arguments(arguments(json!({"a": 2, "b": 3})));
        let result = writer.call_tool(call.clone()).await.unwrap();
        assert_eq!(result.is_error, Some(false));
        assert_eq!(result.structured_content, Some(json!({"data": 5})));
        // Không có permission: như tool không tồn tại.
        let denied = reader.call_tool(call).await.unwrap_err().to_string();
        assert!(denied.contains("Unknown tool `notes.add`"), "{denied}");

        let whoami = reader.call_tool(CallToolRequestParams::new("notes.whoami")).await.unwrap();
        assert_eq!(whoami.structured_content, Some(json!({"data": {"user_id": Uuid::max()}})));
        writer.cancel().await.unwrap();
        reader.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn endpoint_rieng_cua_module_chi_co_tool_cua_module() {
    TestDatabase::run(async |test| {
        let url = serve(test).await;
        let notes = client(&url.at("/notes"), "writer").await;
        let names: Vec<String> =
            notes.list_all_tools().await.unwrap().into_iter().map(|tool| tool.name).collect();
        assert_eq!(names, ["notes.whoami", "notes.add", "notes.issue_key", "notes.who"]);
        let call = CallToolRequestParams::new("notes.add")
            .with_arguments(arguments(json!({"a": 2, "b": 3})));
        assert_eq!(
            notes.call_tool(call).await.unwrap().structured_content,
            Some(json!({"data": 5}))
        );
        // Tool của module khác không có ở đây, kể cả khi người gọi được dùng nó ở `/mcp`.
        let other = notes
            .call_tool(CallToolRequestParams::new("kernel.list_approvals"))
            .await
            .unwrap_err()
            .to_string();
        assert!(other.contains("Unknown tool `kernel.list_approvals`"), "{other}");
        notes.cancel().await.unwrap();

        let kernel = client(&url.at("/kernel"), "reader").await;
        let names: Vec<String> =
            kernel.list_all_tools().await.unwrap().into_iter().map(|tool| tool.name).collect();
        assert_eq!(
            names,
            [
                "kernel.navigation",
                "kernel.get_record_activity",
                "kernel.list_record_types",
                "kernel.list_work",
                "kernel.count_work",
                "kernel.find_records",
                "kernel.current_tenant",
                "kernel.list_my_feature_flags",
                "kernel.list_importers",
                "kernel.create_import",
                "kernel.list_imports",
                "kernel.get_import",
                "kernel.cancel_import",
                "kernel.list_import_errors",
                "kernel.list_jobs",
                "kernel.get_job",
                "kernel.list_approvals",
                "kernel.get_approval",
                "kernel.decide_approval",
            ]
        );
        kernel.cancel().await.unwrap();

        // Cùng lớp xác thực như `/mcp`; module không có thì không có endpoint.
        let http = post_tools_list(test, "/mcp/notes", None).await;
        assert_eq!(http, StatusCode::UNAUTHORIZED);
        let missing = post_tools_list(test, "/mcp/orders", Some("Bearer writer")).await;
        assert_eq!(missing, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// `POST` một lệnh `tools/list` thẳng vào router, trả mã trạng thái.
async fn post_tools_list(test: &TestDatabase, path: &str, token: Option<&str>) -> StatusCode {
    let mut request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, token);
    }
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string();
    let response =
        router(test).await.oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    response.status()
}

#[tokio::test]
async fn loi_cua_tool_co_code_va_thong_bao() {
    TestDatabase::run(async |test| {
        let url = serve(test).await;
        let writer = client(&url, "writer").await;

        let call =
            |value: Value| CallToolRequestParams::new("notes.add").with_arguments(arguments(value));
        let invalid = writer.call_tool(call(json!({"a": 500, "b": 1}))).await.unwrap();
        assert_eq!(invalid.is_error, Some(true));
        let body = invalid.structured_content.unwrap();
        assert_eq!(body["code"], "validation_failed");
        assert_eq!(body["errors"][0]["field"], "a");
        let missing = writer.call_tool(call(json!({"a": 1}))).await.unwrap();
        assert_eq!(missing.structured_content.unwrap()["code"], "validation_failed");
        let conflict = writer.call_tool(call(json!({"a": 1, "b": 13}))).await.unwrap();
        let body = conflict.structured_content.unwrap();
        assert_eq!(
            (body["code"].as_str(), body["message"].as_str()),
            (Some("notes.unlucky"), Some("13 is not allowed."))
        );
        writer.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thieu_hay_sai_token_thi_401() {
    TestDatabase::run(async |test| {
        for authorization in [None, Some("Bearer wrong")] {
            let mut request = Request::builder()
                .method("POST")
                .uri(MCP_PATH)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream");
            if let Some(value) = authorization {
                request = request.header(header::AUTHORIZATION, value);
            }
            let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string();
            let response =
                router(test).await.oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();

            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
        }
    })
    .await
    .unwrap();
}

/// Tool trả secret: response mang `Cache-Control: no-store` (không ai lưu lại, kể cả lớp
/// idempotency); tool khác thì không.
#[tokio::test]
async fn tool_tra_secret_thi_response_no_store() {
    TestDatabase::run(async |test| {
        for (tool, expected) in [("notes.issue_key", Some("no-store")), ("notes.whoami", None)] {
            let body = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": tool, "arguments": {}}
            });
            let request = Request::builder()
                .method("POST")
                .uri(MCP_PATH)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::AUTHORIZATION, "Bearer writer")
                .header(header::HOST, "localhost")
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = router(test).await.oneshot(request).await.unwrap();

            let status = response.status();
            let headers = response.headers().clone();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(status, StatusCode::OK, "{tool}: {}", String::from_utf8_lossy(&bytes));
            let cache = headers.get(header::CACHE_CONTROL);
            assert_eq!(cache.map(|value| value.to_str().unwrap()), expected, "{tool}");
        }
    })
    .await
    .unwrap();
}

/// Tool deprecated: `tools/list` nói rõ, kết quả giữ envelope và kèm cảnh báo cho máy (`_meta`) lẫn
/// cho mô hình (đoạn văn bản).
#[tokio::test]
async fn tool_deprecated_co_cau_deprecated_va_canh_bao_trong_ket_qua() {
    TestDatabase::run(async |test| {
        let url = serve(test).await;
        let reader = client(&url, "reader").await;
        let tools = reader.list_all_tools().await.unwrap();
        let who = tools.iter().find(|tool| tool.name == "notes.who").unwrap();
        let description = who.description.as_deref().unwrap();
        assert!(
            description.ends_with(
                "Tool `notes.who` is deprecated since 2026-11-01. It will be removed on 2027-05-01. \
                 Use `notes.whoami` instead."
            ),
            "{description}"
        );
        let whoami = tools.iter().find(|tool| tool.name == "notes.whoami").unwrap();
        assert!(!whoami.description.as_deref().unwrap().contains("deprecated"));

        let result = reader.call_tool(CallToolRequestParams::new("notes.who")).await.unwrap();
        assert_eq!(result.structured_content, Some(json!({"data": {"user_id": Uuid::max()}})));
        let meta = result.meta.unwrap();
        assert_eq!(
            meta.0["autoxide/deprecation"],
            json!({"since": "2026-11-01", "sunset": "2027-05-01", "successor": "notes.whoami"})
        );
        let warning = serde_json::to_string(&result.content).unwrap();
        assert!(warning.contains("Warning: Tool `notes.who` is deprecated"), "{warning}");
        let plain = reader.call_tool(CallToolRequestParams::new("notes.whoami")).await.unwrap();
        assert!(plain.meta.is_none());
        reader.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_deprecation_cho_tool_khong_co_bi_tu_choi_luc_khoi_dong() {
    struct Wrong;
    impl Module for Wrong {
        fn manifest(&self) -> Manifest {
            Manifest::new("wrong", "").deprecations([
                http::Deprecation::tool("ghost", "2026-11-01"),
                http::Deprecation::tool("real", "2026-11-01").successor("missing"),
                http::Deprecation::tool("real", "not-a-date"),
            ])
        }

        fn start(
            &mut self,
            context: &mut autoxide_kernel::module::StartContext<'_>,
        ) -> Result<(), Error> {
            context.tools([Tool::new(
                "real",
                "x",
                |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) },
            )])?;
            Ok(())
        }
    }

    // Ngày sai: từ chối ngay khi dựng sổ module, như endpoint.
    let error = Modules::new(vec![Box::new(Wrong)]).unwrap_err().to_string();
    assert!(error.contains("deprecation of tool `real` of module `wrong`: `since`"), "{error}");

    struct Missing;
    impl Module for Missing {
        fn manifest(&self) -> Manifest {
            Manifest::new("wrong", "").deprecations([
                http::Deprecation::tool("ghost", "2026-11-01"),
                http::Deprecation::tool("real", "2026-11-01").successor("missing"),
            ])
        }

        fn start(
            &mut self,
            context: &mut autoxide_kernel::module::StartContext<'_>,
        ) -> Result<(), Error> {
            context.tools([Tool::new(
                "real",
                "x",
                |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) },
            )])?;
            Ok(())
        }
    }
    TestDatabase::run(async |test| {
        let error = started(test, vec![Box::new(Missing)]).await.tools().unwrap_err().to_string();
        assert!(error.contains("tool deprecation `ghost`"), "{error}");
        assert!(error.contains("tool successor `missing`"), "{error}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_tool_sai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        struct Broken;
        impl Module for Broken {
            fn manifest(&self) -> Manifest {
                Manifest::new("broken", "")
            }

            fn start(
                &mut self,
                context: &mut autoxide_kernel::module::StartContext<'_>,
            ) -> Result<(), Error> {
                context.tools({
                    let noop = |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) };
                    vec![
                        Tool::new("Bad-Name", "x", noop),
                        Tool::new("twice", "x", noop),
                        Tool::new("twice", "x", noop),
                        Tool::new("locked", "x", noop).requires(NOTES_WRITE),
                        Tool::new("either", "x", noop)
                            .requires(NOTES_WRITE)
                            .or_requires(Permission::new("notes.write_own", "x")),
                        // `requires` hai lần: lần hai thay lần một (bẫy) — báo lỗi khai.
                        Tool::new("double", "x", noop)
                            .requires(NOTES_WRITE)
                            .requires(Permission::new("notes.publish", "x")),
                        Tool::new("extra", "x", noop)
                            .requires(NOTES_WRITE)
                            .also_requires(Permission::new("notes.audit", "x")),
                    ]
                })?;
                Ok(())
            }
        }

        let error = started(test, vec![Box::new(Broken)]).await.tools().unwrap_err().to_string();

        assert!(error.contains("tool `Bad-Name` of module `broken`"), "{error}");
        assert!(error.contains("tool `broken.twice` is declared twice"), "{error}");
        assert!(
            error.contains("requires permission `notes.write`, which no module declares"),
            "{error}"
        );
        assert!(
            error.contains("requires permission `notes.write_own`, which no module declares"),
            "{error}"
        );
        assert!(
            error.contains(
                "tool `broken.double` calls `requires` twice (`notes.write`, then `notes.publish`)"
            ),
            "{error}"
        );
        assert!(
            error.contains("requires permission `notes.audit`, which no module declares"),
            "{error}"
        );
    })
    .await
    .unwrap();
}

/// Tool có nhiều permission thay thế (như REST `permission = [a, b, c]`): có một trong số đó là thấy và gọi được,
/// không có cái nào thì bị từ chối `permission_denied`.
#[test]
fn permission_thay_the() {
    let own = Permission::new("notes.write_own", "Write own notes.");
    let draft = Permission::new("notes.draft", "Write drafts.");
    let noop = |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) };
    let tool = Tool::new("edit", "x", noop)
        .requires(NOTES_WRITE)
        .or_requires(own)
        .or_requires(draft)
        .or_requires(own);
    let with = |permission: &str| Principal::new(Uuid::nil(), [permission.to_owned()]);
    for permission in ["notes.write", "notes.write_own", "notes.draft"] {
        assert!(tool.allows(&with(permission)), "{permission}");
        tool.authorize(&with(permission)).unwrap();
    }
    assert!(!tool.allows(&with("notes.read")));
    assert_eq!(tool.authorize(&with("notes.read")).unwrap_err().code(), "permission_denied");
    // Khai trùng chỉ giữ một lần; thứ tự giữ như lúc khai.
    assert_eq!(
        tool.alternatives().iter().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.write_own", "notes.draft"]
    );
    assert_eq!(
        tool.permissions().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.write", "notes.write_own", "notes.draft"]
    );
}

/// Xác nhận lại (step-up) của tool như REST: chỉ đòi khi mọi permission người gọi đang có trong danh sách đều cần,
/// không phụ thuộc thứ tự khai; người chỉ đọc gọi tool ghi bị từ chối dù có permission thay thế thứ ba.
#[test]
fn permission_thay_the_xac_nhan_lai_va_chi_doc() {
    use autoxide_kernel::access::Risk;
    use autoxide_kernel::unstable::access::{PermissionCatalog, StepUp};
    let purge = Permission::new("notes.purge", "Purge notes.").with_risk(Risk::Destructive);
    let own = Permission::new("notes.write_own", "Write own notes.");
    let noop = |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) };
    let tool =
        Tool::new("edit", "x", noop).requires(NOTES_WRITE).or_requires(own).or_requires(purge);
    let window = jiff::SignedDuration::from_mins(15);
    let stale = || {
        let at = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_mins(20);
        StepUp::new(Some(at), window)
    };
    let with = |names: &[&str]| {
        Principal::new(Uuid::nil(), names.iter().map(|name| (*name).to_owned()))
            .with_step_up(stale())
    };
    // Chỉ có permission thứ ba (Destructive), phiên cũ: phải xác nhận lại.
    assert_eq!(tool.authorize(&with(&["notes.purge"])).unwrap_err().code(), "step_up_required");
    // Có thêm một permission thường: đủ, dù permission Destructive đứng trước hay sau trong danh sách.
    tool.authorize(&with(&["notes.purge", "notes.write_own"])).unwrap();
    let reversed = Tool::new("edit", "x", noop).requires(purge).or_requires(own);
    reversed.authorize(&with(&["notes.purge", "notes.write_own"])).unwrap();
    // Người chỉ đọc: tool ghi bị từ chối trước mọi permission.
    let catalog = PermissionCatalog::new(vec![("notes", vec![NOTES_WRITE, own, purge])]).unwrap();
    let reader = Principal::new(Uuid::nil(), ["notes.purge".to_owned()]).read_only(&catalog);
    assert_eq!(tool.authorize(&reader).unwrap_err().code(), "read_only_access");
    // Chỉ khai `or_requires` (quên `requires`): vẫn cần một permission, không mở cho mọi người.
    let forgot = Tool::new("edit", "x", noop).or_requires(own).or_requires(purge);
    assert!(!forgot.allows(&Principal::new(Uuid::nil(), Vec::<String>::new())));
    assert_eq!(
        forgot.permissions().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.write_own", "notes.purge"]
    );
    // `or_requires` trước `requires`: không mất permission nào, thứ tự khai không đổi kết quả.
    let later = Tool::new("edit", "x", noop).or_requires(own).requires(purge);
    assert_eq!(
        later.permissions().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.purge", "notes.write_own"]
    );
    assert!(later.allows(&Principal::new(Uuid::nil(), ["notes.write_own".to_owned()])));
    // Khai trùng permission chính: chỉ một lần.
    let twice = Tool::new("edit", "x", noop).requires(own).or_requires(own);
    assert_eq!(twice.permissions().count(), 1);
}

/// `also_requires`: người gọi cần permission mở tool VÀ mọi permission thêm — thiếu một là không thấy tool
/// (`allows`, nền của `tools/list`) và gọi bị từ chối; permission thêm cần xác nhận lại thì đòi xác nhận lại như REST.
#[test]
fn permission_them_an_tool_va_tu_choi_luc_goi() {
    use autoxide_kernel::access::Risk;
    use autoxide_kernel::unstable::access::StepUp;
    let read = Permission::new("notes.log.read", "Read the log.");
    let purge = Permission::new("notes.purge", "Purge notes.").with_risk(Risk::Destructive);
    let own = Permission::new("notes.write_own", "Write own notes.");
    let noop = |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) };
    let tool = Tool::new("retry", "x", noop)
        .requires(NOTES_WRITE)
        .or_requires(own)
        .also_requires(read)
        .also_requires(read);
    assert_eq!(tool.also_required(), [read]);
    // Tập "bất kỳ một" không đổi (gate `mcp-parity` so nó với REST).
    assert_eq!(
        tool.permissions().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.write", "notes.write_own"]
    );
    let with =
        |names: &[&str]| Principal::new(Uuid::nil(), names.iter().map(|name| (*name).to_owned()));
    for missing in [vec!["notes.write"], vec!["notes.write_own"], vec!["notes.log.read"], vec![]] {
        let principal = with(&missing);
        assert!(!tool.allows(&principal), "{missing:?}");
        assert_eq!(
            tool.authorize(&principal).unwrap_err().code(),
            "permission_denied",
            "{missing:?}"
        );
    }
    for enough in [["notes.write", "notes.log.read"], ["notes.write_own", "notes.log.read"]] {
        assert!(tool.allows(&with(&enough)), "{enough:?}");
        tool.authorize(&with(&enough)).unwrap();
    }
    // Permission thêm là loại cần xác nhận lại, phiên đã cũ: thấy tool, nhưng gọi phải xác nhận lại.
    let guarded = Tool::new("wipe", "x", noop).requires(NOTES_WRITE).also_requires(purge);
    let at = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_mins(20);
    let stale = with(&["notes.write", "notes.purge"])
        .with_step_up(StepUp::new(Some(at), jiff::SignedDuration::from_mins(15)));
    assert!(guarded.allows(&stale));
    assert_eq!(guarded.authorize(&stale).unwrap_err().code(), "step_up_required");
    let fresh = with(&["notes.write", "notes.purge"]).with_step_up(StepUp::new(
        Some(autoxide_kernel::time::Timestamp::now()),
        jiff::SignedDuration::from_mins(15),
    ));
    guarded.authorize(&fresh).unwrap();
    // Chỉ khai `also_requires`: cần mọi permission của nó.
    let only = Tool::new("audit", "x", noop).also_requires(read).also_requires(NOTES_WRITE);
    assert!(!only.allows(&with(&["notes.log.read"])));
    assert_eq!(only.authorize(&with(&["notes.write"])).unwrap_err().code(), "permission_denied");
    only.authorize(&with(&["notes.write", "notes.log.read"])).unwrap();
}

/// Qua endpoint `/mcp` thật: tool `also_requires` ẩn khỏi `tools/list` và bị từ chối khi thiếu permission chính hay
/// permission thêm; có đủ thì thấy (mô tả nêu permission thêm) và gọi được; permission thêm cần xác nhận lại thì phiên
/// cũ bị đòi xác nhận lại.
#[tokio::test]
async fn tool_also_requires_qua_endpoint() {
    TestDatabase::run(async |test| {
        let url = serve(test).await;
        let name = "notes.purge_notes";
        for token in ["writer", "purge_only", "reader"] {
            let caller = client(&url, token).await;
            let tools = caller.list_all_tools().await.unwrap();
            assert!(!tools.iter().any(|tool| tool.name == name), "{token}");
            let refused = caller.call_tool(CallToolRequestParams::new(name)).await;
            assert!(
                refused.as_ref().is_err() || refused.as_ref().unwrap().is_error == Some(true),
                "{token}: {refused:?}"
            );
        }
        let purger = client(&url, "purger").await;
        let tools = purger.list_all_tools().await.unwrap();
        let tool = tools.iter().find(|tool| tool.name == name).unwrap();
        let description = tool.description.clone().unwrap_or_default();
        assert!(
            description.contains("Requires permission `notes.write`. Also requires `notes.purge`."),
            "{description}"
        );
        let done = purger.call_tool(CallToolRequestParams::new(name)).await.unwrap();
        assert_ne!(done.is_error, Some(true), "{done:?}");
        let stale = client(&url, "stale_purger").await;
        assert!(stale.list_all_tools().await.unwrap().iter().any(|tool| tool.name == name));
        let refused = stale.call_tool(CallToolRequestParams::new(name)).await.unwrap();
        assert_eq!(refused.is_error, Some(true), "{refused:?}");
        assert_eq!(refused.structured_content.unwrap()["code"], "step_up_required");
    })
    .await
    .unwrap();
}

/// Tool cần duyệt: agent gọi thì bị từ chối `approval_required`, người thì chạy.
#[tokio::test]
async fn tool_can_duyet_tu_choi_agent() {
    TestDatabase::run(async |test| {
        let tool = Tool::new("purge", "Purge.", |_, _, _: NoInput| async { Ok(true) })
            .requires_approval_for_agent();
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let database = DatabaseConfig::read(&mut reader);
        let database = reader.finish(database).unwrap().0;
        let database = Database::connect(&database).await.unwrap();
        let tenant = DatabaseRegistry::single(database).default_tenant();
        let person = Principal::new(Uuid::now_v7(), Vec::<String>::new());
        let agent = person.clone().with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let refused = tool.call(tenant.clone(), agent, Value::Null).await.unwrap_err();
        assert_eq!(refused.code(), "approval_required");
        assert_eq!(tool.call(tenant, person, Value::Null).await.unwrap(), Value::Bool(true));
    })
    .await
    .unwrap();
}

/// `POST` một tin nhắn JSON-RPC thẳng vào router với các header cho trước; trả mã và thân JSON (nếu có).
async fn raw(
    endpoint: &Endpoint,
    method: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Option<Value>) {
    let mut request = Request::builder()
        .method(method)
        .uri(&endpoint.path)
        .header(header::AUTHORIZATION, "Bearer writer");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let response = endpoint.router.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).ok())
}

const JSON_HEADERS: [(&str, &str); 2] =
    [("content-type", "application/json"), ("accept", "application/json, text/event-stream")];

fn modern_body(method: &str, params: Value) -> Value {
    let mut params = params;
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    json!({"jsonrpc": "2.0", "id": 9, "method": method, "params": params})
}

#[tokio::test]
async fn client_ban_cu_bat_tay_va_dung_duoc_moi_phien_ban() {
    TestDatabase::run(async |test| {
        let url = serve(test).await;
        for version in ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"] {
            let legacy = McpClient::legacy(
                autoxide_kernel::unstable::http::AppRouter::from_axum(url.router.clone()),
                &url.path,
                Some("writer"),
                version,
            )
            .await
            .unwrap();
            // Máy chủ nhận đúng phiên bản client xin; client kiểm kết quả không mang trường của bản mới.
            assert_eq!(legacy.protocol_version(), version);
            let tools = legacy.list_all_tools().await.unwrap();
            assert!(tools.iter().any(|tool| tool.name == "notes.add"), "{version}");
            let call = CallToolRequestParams::new("notes.add")
                .with_arguments(arguments(json!({"a": 2, "b": 3})));
            let result = legacy.call_tool(call).await.unwrap();
            assert_eq!(result.structured_content, Some(json!({"data": 5})), "{version}");
            assert_eq!(legacy.request("ping", json!({})).await.unwrap(), json!({}));
        }
        // Phiên bản lạ hay bản không còn `initialize`: máy chủ trả bản cũ mới nhất.
        for asked in ["1900-01-01", "2026-07-28"] {
            let (status, body) = raw(
                &url,
                "POST",
                &JSON_HEADERS,
                Some(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                    "protocolVersion": asked, "capabilities": {},
                    "clientInfo": {"name": "t", "version": "1"}
                }})),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let result = &body.unwrap()["result"];
            assert_eq!(result["protocolVersion"], "2025-11-25", "{asked}");
            assert_eq!(result["serverInfo"]["name"], "autoxide");
            assert_eq!(
                result["capabilities"],
                json!({"prompts": {}, "resources": {}, "tools": {}})
            );
            assert!(result["instructions"].as_str().unwrap().contains("/mcp/<module>"));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ban_moi_discover_va_loi_theo_dac_ta() {
    TestDatabase::run(async |test| {
        let url = serve(test).await;
        let modern = client(&url, "writer").await;
        let discover = modern.discover().await.unwrap();
        assert_eq!(discover["supportedVersions"][0], "2026-07-28");
        assert!(discover["supportedVersions"].as_array().unwrap().contains(&json!("2024-11-05")));
        assert_eq!(discover["capabilities"]["tools"], json!({}));

        // Bản mới không còn `ping`; method lạ: 404 kèm lỗi JSON-RPC (bản cũ: 200).
        let ping = modern.request("ping", json!({})).await.unwrap_err();
        assert_eq!(
            (ping.status, ping.error.unwrap()["code"].clone()),
            (autoxide_testkit::http::StatusCode::NOT_FOUND, json!(-32601))
        );
        let headers = |method: &'static str| {
            let mut headers = JSON_HEADERS.to_vec();
            headers.extend([("mcp-protocol-version", "2026-07-28"), ("mcp-method", method)]);
            headers
        };
        let (status, body) =
            raw(&url, "POST", &headers("nope/x"), Some(modern_body("nope/x", json!({})))).await;
        assert_eq!(
            (status, body.unwrap()["error"]["code"].clone()),
            (StatusCode::NOT_FOUND, json!(-32601))
        );
        let (status, body) = raw(
            &url,
            "POST",
            &JSON_HEADERS,
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "nope/x"})),
        )
        .await;
        assert_eq!(
            (status, body.unwrap()["error"]["code"].clone()),
            (StatusCode::OK, json!(-32601))
        );

        // Phiên bản không hỗ trợ: 400, liệt kê phiên bản hỗ trợ.
        let mut unsupported = modern_body("tools/list", json!({}));
        unsupported["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] =
            json!("2099-01-01");
        let mut odd = JSON_HEADERS.to_vec();
        odd.extend([("mcp-protocol-version", "2099-01-01"), ("mcp-method", "tools/list")]);
        let (status, body) = raw(&url, "POST", &odd, Some(unsupported)).await;
        let error = body.unwrap()["error"].clone();
        assert_eq!((status, error["code"].clone()), (StatusCode::BAD_REQUEST, json!(-32022)));
        assert_eq!(error["data"]["requested"], "2099-01-01");

        // Header không khớp thân: 400, -32020. Thiếu `clientCapabilities`: 400, -32602.
        let mut wrong_name = headers("tools/call");
        wrong_name.push(("mcp-name", "notes.whoami"));
        let call =
            modern_body("tools/call", json!({"name": "notes.add", "arguments": {"a": 1, "b": 1}}));
        let (status, body) = raw(&url, "POST", &wrong_name, Some(call)).await;
        assert_eq!(
            (status, body.unwrap()["error"]["code"].clone()),
            (StatusCode::BAD_REQUEST, json!(-32020))
        );
        let mut no_capabilities = modern_body("tools/list", json!({}));
        no_capabilities["params"]["_meta"]
            .as_object_mut()
            .unwrap()
            .remove("io.modelcontextprotocol/clientCapabilities");
        let (status, body) = raw(&url, "POST", &headers("tools/list"), Some(no_capabilities)).await;
        assert_eq!(
            (status, body.unwrap()["error"]["code"].clone()),
            (StatusCode::BAD_REQUEST, json!(-32602))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lop_http_kiem_phuong_thuc_accept_content_type_va_origin() {
    TestDatabase::run(async |test| {
        let url = serve(test).await;
        // Không giữ phiên, không luồng GET.
        assert_eq!(raw(&url, "GET", &JSON_HEADERS, None).await.0, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            raw(&url, "DELETE", &JSON_HEADERS, None).await.0,
            StatusCode::METHOD_NOT_ALLOWED
        );
        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let json_only = [("content-type", "application/json"), ("accept", "application/json")];
        assert_eq!(
            raw(&url, "POST", &json_only, Some(list.clone())).await.0,
            StatusCode::NOT_ACCEPTABLE
        );
        let text =
            [("content-type", "text/plain"), ("accept", "application/json, text/event-stream")];
        assert_eq!(
            raw(&url, "POST", &text, Some(list.clone())).await.0,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        // Thông báo: 202, không thân. Thân không phải một tin nhắn JSON-RPC: 400 với lỗi -32600.
        let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        assert_eq!(
            raw(&url, "POST", &JSON_HEADERS, Some(notification)).await,
            (StatusCode::ACCEPTED, None)
        );
        let (status, body) = raw(&url, "POST", &JSON_HEADERS, Some(json!("{"))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body.unwrap()["error"]["code"], -32600);
        // Không khai origin nào (mặc định): trình duyệt từ trang khác không gọi được.
        let mut from_browser = JSON_HEADERS.to_vec();
        from_browser.push(("origin", "https://evil.example"));
        assert_eq!(raw(&url, "POST", &from_browser, Some(list)).await.0, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Hợp đồng tool đủ cho agent: `title`, `outputSchema` sinh từ kiểu trả về (bọc như REST), đủ bốn gợi
/// ý; kết quả lỗi không có `structuredContent` (phải khớp `outputSchema`), thân lỗi là JSON trong khối văn bản.
#[tokio::test]
async fn tool_co_tieu_de_schema_ket_qua_va_goi_y() {
    TestDatabase::run(async |test| {
        let url = serve(test).await;
        let mut headers = JSON_HEADERS.to_vec();
        headers.extend([("mcp-protocol-version", "2026-07-28"), ("mcp-method", "tools/list")]);
        let (status, body) =
            raw(&url, "POST", &headers, Some(modern_body("tools/list", json!({})))).await;
        assert_eq!(status, StatusCode::OK);
        let tools = body.unwrap()["result"]["tools"].clone();
        let tool = |name: &str| {
            tools.as_array().unwrap().iter().find(|tool| tool["name"] == name).unwrap().clone()
        };
        let add = tool("notes.add");
        assert_eq!(add["title"], "Add");
        assert_eq!(
            add["outputSchema"],
            json!({
                "type": "object",
                "properties": {"data": {"type": "integer", "format": "int64"}},
                "required": ["data"]
            })
        );
        assert_eq!(
            add["annotations"],
            json!({
                "title": "Add",
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            })
        );
        // Tool chỉ đọc luôn idempotent.
        assert_eq!(tool("notes.whoami")["annotations"]["idempotentHint"], true);
        assert_eq!(tool("notes.issue_key")["title"], "Issue key");

        let mut headers = JSON_HEADERS.to_vec();
        headers.extend([
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", "notes.add"),
        ]);
        let call =
            modern_body("tools/call", json!({"name": "notes.add", "arguments": {"a": 1, "b": 13}}));
        let (status, body) = raw(&url, "POST", &headers, Some(call)).await;
        assert_eq!(status, StatusCode::OK);
        let result = body.unwrap()["result"].clone();
        assert_eq!(result["isError"], true);
        assert!(result.get("structuredContent").is_none(), "{result}");
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["code"], "notes.unlucky");
    })
    .await
    .unwrap();
}

/// Module có hơn một trang tool (trang 500): `tools/list` trả `nextCursor`, client đi hết các trang.
struct Many;

impl Module for Many {
    fn manifest(&self) -> Manifest {
        Manifest::new("many", "")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.tools(
            (0..501)
                .map(|index| {
                    // Tên tool là `&'static str`: trong test, rò một chuỗi nhỏ là chấp nhận được.
                    let name: &'static str = Box::leak(format!("tool_{index:03}").into_boxed_str());
                    Tool::new(
                        name,
                        "Do nothing.",
                        |_: TenantContext, _: Principal, _: NoInput| async { Ok(0) },
                    )
                    .for_any_signed_in()
                    .read_only()
                })
                .collect::<Vec<_>>(),
        )?;
        Ok(())
    }
}

#[tokio::test]
async fn tools_list_phan_trang_bang_cursor() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = HttpConfig::read(&mut reader);
        let database = DatabaseConfig::read(&mut reader);
        let (config, database) = reader
            .finish(config.and_then(|config| database.map(|database| (config, database))))
            .unwrap()
            .0;
        let database = Database::connect(&database).await.unwrap();
        let mut modules = Modules::new(vec![Box::new(Many)]).unwrap();
        modules.start(&database).unwrap();
        let extras = autoxide_kernel::unstable::http::Extras::default()
            .authenticator(Some(Arc::new(FakeAuthenticator)))
            .tools(modules.tools().unwrap())
            .tenancy(DatabaseRegistry::single(database));
        let router = autoxide_kernel::unstable::http::build(
            &config,
            autoxide_kernel::http::Routes::new(),
            Vec::new(),
            extras,
        )
        .router;
        let mcp = McpClient::new(router, "/mcp/many", Some("reader"));

        let (first, next) = mcp.list_page("tools/list", "tools", None).await.unwrap();
        assert_eq!(first.len(), 500);
        let next = next.expect("a second page");
        let (second, last) = mcp.list_page("tools/list", "tools", Some(&next)).await.unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0]["name"], "many.tool_500");
        assert_eq!(last, None);
        assert_eq!(mcp.list_all_tools().await.unwrap().len(), 501);

        let broken = mcp.list_page("tools/list", "tools", Some("not-a-cursor")).await.unwrap_err();
        assert_eq!(broken.error.unwrap()["code"], -32602);
    })
    .await
    .unwrap();
}

/// Khởi động `modules` trên database thử: tool, prompt và resource của module chỉ có sau `start`.
async fn started(test: &TestDatabase, modules: Vec<Box<dyn Module>>) -> Modules {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let mut modules = Modules::new(modules).unwrap();
    modules.start(&database).unwrap();
    modules
}
