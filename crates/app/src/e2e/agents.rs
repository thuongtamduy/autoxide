//! Bề mặt cho AI agent của cả binary (bước 40 P2): `/llms.txt` nêu đủ module và không có link chết,
//! resource schema khớp OpenAPI, prompt của `content` / `comments` theo permission.

use autoxide_kernel::unstable::mcp::SCHEMA_MIME;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::{GetPromptRequestParams, ReadResourceRequestParams, ResourceContents};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

/// App với mọi module của binary; `agent` có quyền đọc / viết nháp nội dung và kiểm duyệt bình
/// luận, `reader` chỉ đọc nội dung.
async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-agents-{}", uuid::Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_HTTP_API_DOCS", "true")
        .user(
            "agent",
            1,
            &["content.read", "content.write_own", "comments.read", "comments.moderate"],
        )
        .user("reader", 2, &["content.read"]);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

fn text(contents: &[ResourceContents]) -> String {
    match contents {
        [ResourceContents::TextResourceContents { text, .. }] => text.clone(),
        other => panic!("one text content expected: {other:?}"),
    }
}

#[test]
fn moi_module_co_mo_ta() {
    let missing: Vec<&str> = crate::modules::all()
        .iter()
        .filter(|module| module.manifest().description().trim().is_empty())
        .map(|module| module.manifest().name())
        .collect();
    assert!(missing.is_empty(), "modules without `Manifest::new`: {missing:?}");
}

#[tokio::test]
async fn llms_txt_co_moi_module_va_link() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let response = app.get("/llms.txt").send().await.unwrap();
        assert_eq!(response.status_code(), StatusCode::OK);
        let text = response.text();
        for (name, description) in app.modules().descriptions() {
            let line = format!("- [{name}](/api/v1/kernel/modules/{name}): {description}");
            assert!(text.contains(&line), "missing `{line}` in:\n{text}");
        }
        // Mỗi module: link tới tài liệu OpenAPI và endpoint MCP riêng, cùng tên tool.
        for expected in [
            "  - [OpenAPI](/api/v1/openapi/content.json) · [MCP](/mcp/content) · tools: ",
            "`content.create_draft`",
            "/api/v1/openapi/<module>.json",
        ] {
            assert!(text.contains(expected), "missing {expected} in:\n{text}");
        }
        for expected in [
            "`content.draft_post`",
            "`comments.moderate_queue`",
            "`autoxide://content/guide`",
            "`autoxide://content/schema/entry`",
            "`autoxide://comments/guide`",
            "`autoxide://kernel/modules`",
            "POST /api/v1/auth/api-keys",
        ] {
            assert!(text.contains(expected), "missing {expected} in:\n{text}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn moi_link_trong_llms_txt_khong_404() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let text = app.get("/llms.txt").send().await.unwrap().text();
        let links: Vec<String> = text
            .split("](")
            .skip(1)
            .filter_map(|rest| rest.split(')').next())
            .map(str::to_owned)
            .collect();
        assert!(links.len() > 20, "{links:?}");
        for link in links {
            // Không kiểm hợp đồng: `/mcp` trả 401 kiểu Problem nhưng `GET` không có trong OpenAPI.
            let response = app.get(&link).unchecked().send().await.unwrap();
            assert!(
                matches!(response.status_code().as_u16(), 200 | 401),
                "{link}: {}",
                response.status_code()
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn openapi_rieng_cua_module_khop_ban_chung_va_mcp_rieng() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let full = serde_json::to_value(app.openapi()).unwrap();
        let mut documented = 0;
        for (name, _) in app.modules().descriptions() {
            let prefix = format!("/api/v1/{name}");
            let expected: Vec<&String> = full["paths"]
                .as_object()
                .unwrap()
                .keys()
                .filter(|path| *path == &prefix || path.starts_with(&format!("{prefix}/")))
                .collect();
            let response = app.get(&format!("/api/v1/openapi/{name}.json")).send().await.unwrap();
            if expected.is_empty() {
                assert_eq!(response.status_code(), StatusCode::NOT_FOUND, "{name}");
                continue;
            }
            assert_eq!(response.status_code(), StatusCode::OK, "{name}");
            let document = response.json();
            let paths: Vec<&String> = document["paths"].as_object().unwrap().keys().collect();
            assert_eq!(paths, expected, "{name}");
            for path in paths {
                assert_eq!(document["paths"][path], full["paths"][path], "{name} {path}");
            }
            // Mọi `$ref` trỏ tới phần có trong chính tài liệu (schema, response, header dùng chung…), schema cùng
            // nội dung như bản chung.
            let schemas = document["components"]["schemas"].as_object().unwrap();
            for (schema, value) in schemas {
                assert_eq!(value, &full["components"]["schemas"][schema], "{name} {schema}");
            }
            let mut refs = Vec::new();
            collect_refs(&document, &mut refs);
            for reference in refs {
                let target =
                    reference.strip_prefix('#').and_then(|pointer| document.pointer(pointer));
                assert!(target.is_some(), "{name}: dangling {reference}");
            }
            documented += 1;
        }
        assert!(documented > 15, "only {documented} modules have a document");

        let missing = app.get("/api/v1/openapi/marketplace.json").send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(missing.json()["code"], "openapi_module_not_found");
        let no_suffix = app.get("/api/v1/openapi/content").send().await.unwrap();
        assert_eq!(no_suffix.status_code(), StatusCode::NOT_FOUND);

        // Endpoint MCP riêng: chỉ tool, resource, prompt của module đó, vẫn theo permission.
        let agent = app.mcp_at("agent", "/mcp/content").await.unwrap();
        let tools = agent.list_all_tools().await.unwrap();
        assert!(!tools.is_empty());
        assert!(tools.iter().all(|tool| tool.name.starts_with("content.")), "{tools:?}");
        let resources = agent.list_all_resources().await.unwrap();
        assert!(resources.iter().all(|resource| resource.uri.starts_with("autoxide://content/")));
        let prompts = agent.list_all_prompts().await.unwrap();
        assert_eq!(
            prompts.iter().map(|prompt| prompt.name.as_str()).collect::<Vec<_>>(),
            ["content.draft_post"]
        );
        agent.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

fn collect_refs(node: &Value, refs: &mut Vec<String>) {
    match node {
        Value::Object(map) => {
            for (key, value) in map {
                match value {
                    Value::String(reference) if key == "$ref" => refs.push(reference.clone()),
                    _ => collect_refs(value, refs),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_refs(item, refs)),
        _ => {}
    }
}

#[tokio::test]
async fn schema_resource_khop_openapi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let agent = app.mcp("agent").await.unwrap();
        let listed = agent.list_all_resources().await.unwrap();
        let entry = listed
            .iter()
            .find(|resource| resource.uri == "autoxide://content/schema/entry")
            .unwrap();
        assert_eq!(entry.mime_type.as_deref(), Some(SCHEMA_MIME));
        let read = agent
            .read_resource(ReadResourceRequestParams::new("autoxide://content/schema/entry"))
            .await
            .unwrap();
        let mut schema: Value = serde_json::from_str(&text(&read.contents)).unwrap();
        let contract = serde_json::to_value(app.openapi()).unwrap();
        let components = &contract["components"]["schemas"];
        // Kiểu con nhúng trong `$defs` bằng đúng schema cùng tên trong OpenAPI.
        let defs = schema.as_object_mut().unwrap().remove("$defs").unwrap();
        for (name, nested) in defs.as_object().unwrap() {
            let mut nested = nested.clone();
            back_to_components(&mut nested);
            assert_eq!(&nested, &components[name], "nested schema {name}");
        }
        let object = schema.as_object_mut().unwrap();
        object.remove("$schema");
        assert_eq!(object.remove("title"), Some(Value::from("EntryResponse")));
        back_to_components(&mut schema);
        assert_eq!(schema, components["EntryResponse"]);
        agent.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// `#/$defs/X` của resource về lại `#/components/schemas/X` của OpenAPI.
fn back_to_components(node: &mut Value) {
    match node {
        Value::Object(object) => {
            for (key, value) in object.iter_mut() {
                match value {
                    Value::String(target) if key == "$ref" => {
                        *target = target.replace("#/$defs/", "#/components/schemas/");
                    }
                    _ => back_to_components(value),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(back_to_components),
        _ => {}
    }
}

#[tokio::test]
async fn prompt_cua_module_theo_permission() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let agent = app.mcp("agent").await.unwrap();
        let names: Vec<String> =
            agent.list_all_prompts().await.unwrap().into_iter().map(|prompt| prompt.name).collect();
        assert_eq!(names, ["content.draft_post", "comments.moderate_queue"]);
        let Value::Object(arguments) =
            serde_json::json!({"topic": "Đà Lạt mùa hoa", "locale": "vi"})
        else {
            unreachable!()
        };
        let prompt = agent
            .get_prompt(GetPromptRequestParams::new("content.draft_post").with_arguments(arguments))
            .await
            .unwrap();
        let message = serde_json::to_value(&prompt.messages[0]).unwrap();
        let body = message["content"]["text"].as_str().unwrap();
        assert!(body.contains("<topic>\nĐà Lạt mùa hoa\n</topic>"), "{body}");
        assert!(body.contains("`content.create_draft`"), "{body}");
        let guide = agent
            .read_resource(ReadResourceRequestParams::new("autoxide://comments/guide"))
            .await
            .unwrap();
        assert!(text(&guide.contents).starts_with("# Moderating comments"));

        // Chỉ đọc nội dung: không viết nháp được nên không thấy prompt; không đọc được quy tắc kiểm
        // duyệt.
        let reader = app.mcp("reader").await.unwrap();
        assert!(reader.list_all_prompts().await.unwrap().is_empty());
        let denied = reader
            .read_resource(ReadResourceRequestParams::new("autoxide://comments/guide"))
            .await
            .unwrap_err()
            .to_string();
        assert!(denied.contains("Unknown resource"), "{denied}");
        agent.cancel().await.unwrap();
        reader.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// `/llms-full.txt` và `/.well-known/api-catalog`: bản đầy đủ nêu mọi endpoint với quyền và
/// dấu duyệt, mọi tool; danh mục RFC 9727 trỏ tới đường có thật (không 404).
#[tokio::test]
async fn llms_full_va_api_catalog() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let full = app.get("/llms-full.txt").send().await.unwrap();
        assert_eq!(full.status_code(), StatusCode::OK);
        let full = full.text();
        let overview = app.get("/llms.txt").send().await.unwrap().text();
        assert!(full.starts_with(&overview));
        assert!(
            full.contains(
                "- `POST /api/v1/orders/{id}/refunds`: Refund an order. [`orders.refund`] [approval]"
            ),
            "{full}"
        );
        assert!(full.contains("- `orders.refund_order`: "), "{full}");

        let catalog = app.get("/.well-known/api-catalog").send().await.unwrap();
        assert_eq!(catalog.status_code(), StatusCode::OK);
        assert!(catalog.header("content-type").starts_with("application/linkset+json"));
        let catalog: Value = serde_json::from_slice(catalog.body()).unwrap();
        let entries = catalog["linkset"].as_array().unwrap();
        assert_eq!(entries[0]["anchor"], "/api/v1");
        assert_eq!(entries[1]["anchor"], "/mcp");
        for entry in entries {
            for (relation, links) in entry.as_object().unwrap() {
                if relation == "anchor" {
                    continue;
                }
                let href = links[0]["href"].as_str().unwrap();
                let status = app.get(href).send().await.unwrap().status_code();
                assert_eq!(status, StatusCode::OK, "{relation} {href}");
            }
        }
    })
    .await
    .unwrap();
}

/// Đối chiếu scheme `apiKey` của OpenAPI với hành vi thật: gọi MỌI thao tác có `apiKey` bằng một
/// API key có đủ mọi permission (tham số đường dẫn là UUID rỗng, thân `{}`); không thao tác nào được trả một mã từ chối
/// API key. Thao tác từ chối API key phải nêu mã đó trong tài liệu để kernel bỏ `apiKey` khỏi nó.
#[tokio::test]
async fn thao_tac_ghi_api_key_thi_nhan_api_key() {
    TestDatabase::run(async |test| {
        let document: Value = {
            let probe = app(test).await;
            serde_json::to_value(probe.openapi()).unwrap()
        };
        let mut permissions = std::collections::BTreeSet::new();
        collect_permissions(&document, &mut permissions);
        let principal =
            autoxide_kernel::access::Principal::new(uuid::Uuid::from_u128(9), permissions)
                .via_api_key(uuid::Uuid::from_u128(99));
        let dir = std::env::temp_dir().join(format!("autoxide-apikey-{}", uuid::Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .principal("machine", principal);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let refused = |code: &str| {
            code.ends_with("session_required")
                || code.starts_with("auth.api_key_cannot_")
                || code == "kernel.approval_forbidden"
        };
        let nil = uuid::Uuid::nil().to_string();
        let mut called = 0;
        let mut wrong = Vec::new();
        let mut refused_bearer_only = 0;
        for (path, item) in document["paths"].as_object().unwrap() {
            for (method, operation) in item.as_object().unwrap() {
                let lists_api_key = operation["security"].as_array().is_some_and(|security| {
                    security.iter().any(|entry| entry.get("apiKey").is_some())
                });
                let uri = path
                    .split('/')
                    .map(|part| if part.starts_with('{') { nil.as_str() } else { part })
                    .collect::<Vec<_>>()
                    .join("/");
                let request = match method.as_str() {
                    "get" => app.get(&uri),
                    "delete" => app.delete(&uri),
                    "post" => app.post(&uri).json(serde_json::json!({})),
                    "put" => app.put(&uri).json(serde_json::json!({})),
                    "patch" => app.patch(&uri).json(serde_json::json!({})),
                    _ => continue,
                };
                let response = request.token("machine").unchecked().send().await.unwrap();
                let code = response.json().get("code").and_then(Value::as_str).map(str::to_owned);
                let refused_here = code.as_deref().is_some_and(refused);
                if !lists_api_key {
                    // Chiều ngược: thao tác chỉ `bearer` mà tới được chỗ kiểm thì phải từ chối API key.
                    refused_bearer_only += usize::from(refused_here);
                    continue;
                }
                called += 1;
                if refused_here {
                    wrong.push(format!(
                        "{} {path}: {}",
                        method.to_uppercase(),
                        code.unwrap_or_default()
                    ));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(called > 500, "only {called} operations list apiKey");
        assert!(wrong.is_empty(), "these list `apiKey` but refuse API keys: {wrong:#?}");
        // Thao tác chỉ `bearer` thường dừng ở bước kiểm đầu vào (`{}` không hợp lệ) trước chỗ từ chối API key; ít nhất
        // vài thao tác (2 lúc viết bài này) tới được chỗ đó và từ chối thật. Bài đầy đủ (dữ liệu mẫu hợp lệ, mọi thao
        // tác chỉ `bearer`, key thật): `e2e::bearer_only`.
        assert!(
            refused_bearer_only >= 2,
            "only {refused_bearer_only} bearer-only operations refused the API key"
        );
    })
    .await
    .unwrap();
}

/// Mọi permission khai trong `x-permissions` của tài liệu.
fn collect_permissions(node: &Value, into: &mut std::collections::BTreeSet<String>) {
    match node {
        Value::Object(map) => {
            for (key, value) in map {
                match value {
                    Value::Array(names) if key == "x-permissions" => {
                        into.extend(names.iter().filter_map(Value::as_str).map(str::to_owned));
                    }
                    _ => collect_permissions(value, into),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_permissions(item, into)),
        _ => {}
    }
}
