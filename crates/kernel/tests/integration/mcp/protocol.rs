//! Nhóm con của `mcp`: xem `super`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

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
