//! Lỗi của chạy thử vòng 1 qua `/mcp` (UT-5): `tools/list` ẩn tool luôn lỗi với API key, `Idempotency-Key` trùng
//! (lần gửi lại đánh `id` JSON-RPC mới vẫn nhận kết quả cũ; khác nội dung thì lỗi tool theo ngôn ngữ của client) và
//! `precondition_failed` nói về tham số `version` bằng tiếng Anh lẫn tiếng Việt.

use autoxide_kernel::access::Principal;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::usable::kit::{ADMIN, app_with, every_permission, get};

const MACHINE: &str = "machine";

/// Client MCP của `token` trên `/mcp`, kèm các header thêm.
fn client(app: &TestApp, token: &str, headers: &[(&str, &str)]) -> McpClient {
    let mut client = McpClient::new(app.router(), "/mcp", Some(token));
    for (name, value) in headers {
        client = client.with_header(name, value);
    }
    client
}

/// `tools/call` thô: trả `result` (kể cả khi `isError`), không gọi `tools/list` trước như `call_tool`.
async fn call(client: &McpClient, name: &str, arguments: Value) -> Value {
    client
        .request("tools/call", json!({"name": name, "arguments": arguments}))
        .await
        .unwrap_or_else(|error| panic!("tool {name}: {error}"))
}

/// Nội dung bài viết hợp lệ (tài liệu `doc` có một đoạn).
fn doc(text: &str) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]})
}

/// Kết quả của tool không phải lỗi.
fn succeeded(result: &Value) {
    assert!(result["isError"] != json!(true), "{result}");
}

/// Thân lỗi (`code`, `message`) của kết quả `isError`.
fn failure(result: &Value) -> Value {
    assert_eq!(result["isError"], true, "{result}");
    let text = result["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{result}"));
    serde_json::from_str(text).unwrap_or_else(|_| panic!("{text}"))
}

async fn app(test: &TestDatabase) -> TestApp {
    // Một "API key" với mọi permission: người gọi đi qua credential của key, như agent thật.
    let permissions: std::collections::BTreeSet<String> = every_permission().into_iter().collect();
    let principal = Principal::new(uuid::Uuid::from_u128(9), permissions)
        .via_api_key(uuid::Uuid::from_u128(99));
    app_with(test, |builder| builder.principal(MACHINE, principal)).await
}

#[tokio::test]
async fn tools_list_an_create_api_key_voi_api_key() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let names = |tools: Vec<autoxide_testkit::mcp::Tool>| -> Vec<String> {
            tools.into_iter().map(|tool| tool.name).collect()
        };
        let by_session = names(client(&app, ADMIN, &[]).list_all_tools().await.unwrap());
        // Người đăng nhập thấy tool tạo API key; key không tự đẻ key (tool luôn trả `auth.api_key_cannot_*`).
        assert!(by_session.iter().any(|name| name == "auth.create_api_key"), "{by_session:?}");
        let by_key = names(client(&app, MACHINE, &[]).list_all_tools().await.unwrap());
        assert!(!by_key.iter().any(|name| name == "auth.create_api_key"), "{by_key:?}");
        // Tool khác vẫn có: chỉ ẩn thứ luôn lỗi.
        assert!(by_key.iter().any(|name| name == "content.create_draft"), "{by_key:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn idempotency_key_trung_qua_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let draft = json!({"kind": "post", "title": "Bài đầu", "body": doc("Nội dung")});
        // Cùng key, cùng nội dung, nhưng mỗi lần gửi `id` JSON-RPC khác (client đánh số lại): nhận lại đúng kết quả
        // lần đầu, bài chỉ được tạo một lần, và câu trả lời mang `id` của chính lần gửi này.
        let first_client = client(&app, ADMIN, &[("idempotency-key", "draft-1")]);
        let first = call(&first_client, "content.create_draft", draft.clone()).await;
        succeeded(&first);
        let again = call(&first_client, "content.create_draft", draft.clone()).await;
        assert_eq!(again, first);
        let entries = get(&app, "/api/v1/content/entries").await;
        assert_eq!(entries["data"].as_array().unwrap().len(), 1, "{entries}");

        // Cùng key, nội dung khác: lỗi tool (không phải HTTP 422), theo ngôn ngữ của client.
        let other = json!({"kind": "post", "title": "Bài khác", "body": doc("Nội dung")});
        let en = call(&first_client, "content.create_draft", other.clone()).await;
        let en = failure(&en);
        assert_eq!(en["code"], "idempotency_key_reused", "{en}");
        assert!(en["message"].as_str().unwrap().contains("different request"), "{en}");
        let vi_client =
            client(&app, ADMIN, &[("idempotency-key", "draft-1"), ("accept-language", "vi")]);
        let vi = failure(&call(&vi_client, "content.create_draft", other).await);
        assert_eq!(vi["code"], "idempotency_key_reused", "{vi}");
        assert!(vi["message"].as_str().unwrap().contains("request khác"), "{vi}");
        let entries = get(&app, "/api/v1/content/entries").await;
        assert_eq!(entries["data"].as_array().unwrap().len(), 1, "{entries}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn precondition_failed_qua_mcp_noi_ve_version() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let admin = client(&app, ADMIN, &[]);
        let created = call(
            &admin,
            "content.create_draft",
            json!({"kind": "post", "title": "A", "body": doc("Nội dung")}),
        )
        .await;
        succeeded(&created);
        let data = &created["structuredContent"]["data"];
        let (id, version) = (data["id"].clone(), data["version"].clone());
        let updated =
            call(&admin, "content.update", json!({"id": id, "version": version, "title": "B"}))
                .await;
        succeeded(&updated);
        // `version` cũ: lỗi nói về `version` (không nhắc header `If-Match` của REST), cả hai ngôn ngữ.
        let stale = json!({"id": id, "version": version, "title": "C"});
        let en = failure(&call(&admin, "content.update", stale.clone()).await);
        assert_eq!(en["code"], "precondition_failed", "{en}");
        let en_message = en["message"].as_str().unwrap();
        assert!(en_message.contains("version") && !en_message.contains("If-Match"), "{en}");
        let vi_client = client(&app, ADMIN, &[("accept-language", "vi")]);
        let vi = failure(&call(&vi_client, "content.update", stale).await);
        assert_eq!(vi["code"], "precondition_failed", "{vi}");
        let vi_message = vi["message"].as_str().unwrap();
        assert!(vi_message.contains("version") && !vi_message.contains("If-Match"), "{vi}");
        assert_ne!(vi_message, en_message, "{vi}");
    })
    .await
    .unwrap();
}
