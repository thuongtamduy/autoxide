//! Lỗi của chạy thử vòng 1 qua `/mcp` (UT-5): `tools/list` ẩn tool luôn lỗi với API key, `Idempotency-Key` trùng
//! (lần gửi lại đánh `id` JSON-RPC mới vẫn nhận kết quả cũ; khác nội dung thì lỗi tool theo ngôn ngữ của client) và
//! `precondition_failed` nói về tham số `version` bằng tiếng Anh lẫn tiếng Việt.
//!
//! Không tool nào của các module giữ lại nhận `version` (khoá lạc quan qua MCP), nên bài `precondition_failed` dùng
//! một module giả `probe` có một tool như thế; phần còn lại dùng tool thật của `organizations` / `auth`.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, changed};
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::Deserialize;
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

/// Phiên bản hiện tại (số micro giây của `ETag`) của bản ghi duy nhất mà tool `probe.update` sửa.
const PROBE_VERSION: i64 = 2;

/// The record to change.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct ProbeUpdate {
    /// The `version` read earlier.
    version: String,
}

/// Module giả: một tool sửa bản ghi theo `version` như tool thật (`IfMatch::from_value`).
struct Probe;

#[cfg(test)]
impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.tools(vec![
            Tool::new(
                "update",
                "Change the record if `version` is still current.",
                |_: TenantContext, _: Principal, input: ProbeUpdate| async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    if expected.is_some_and(|version| version.as_unix_micros() != PROBE_VERSION) {
                        return Err(changed());
                    }
                    Ok::<_, Error>(json!({"version": PROBE_VERSION + 1}))
                },
            )
            .for_any_signed_in(),
        ])
    }
}

async fn app(test: &TestDatabase) -> TestApp {
    // Một "API key" với mọi permission: người gọi đi qua credential của key, như agent thật.
    let permissions: std::collections::BTreeSet<String> = every_permission().into_iter().collect();
    let principal = Principal::new(uuid::Uuid::from_u128(9), permissions)
        .via_api_key(uuid::Uuid::from_u128(99));
    app_with(test, |builder| builder.principal(MACHINE, principal).module(Probe)).await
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
        assert!(by_key.iter().any(|name| name == "organizations.create_group"), "{by_key:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn idempotency_key_trung_qua_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let group = json!({"name": "Cửa hàng phía bắc"});
        // Cùng key, cùng nội dung, nhưng mỗi lần gửi `id` JSON-RPC khác (client đánh số lại): nhận lại đúng kết quả
        // lần đầu, nhóm chỉ được tạo một lần (lần tạo thật thứ hai cùng tên sẽ là lỗi trùng tên), và câu trả lời
        // mang `id` của chính lần gửi này.
        let first_client = client(&app, ADMIN, &[("idempotency-key", "group-1")]);
        let first = call(&first_client, "organizations.create_group", group.clone()).await;
        succeeded(&first);
        let again = call(&first_client, "organizations.create_group", group.clone()).await;
        assert_eq!(again, first);
        let groups = get(&app, "/api/v1/organizations/groups").await;
        assert_eq!(groups["data"].as_array().unwrap().len(), 1, "{groups}");

        // Cùng key, nội dung khác: lỗi tool (không phải HTTP 422), theo ngôn ngữ của client.
        let other = json!({"name": "Cửa hàng phía nam"});
        let en = failure(&call(&first_client, "organizations.create_group", other.clone()).await);
        assert_eq!(en["code"], "idempotency_key_reused", "{en}");
        assert!(en["message"].as_str().unwrap().contains("different request"), "{en}");
        let vi_client =
            client(&app, ADMIN, &[("idempotency-key", "group-1"), ("accept-language", "vi")]);
        let vi = failure(&call(&vi_client, "organizations.create_group", other).await);
        assert_eq!(vi["code"], "idempotency_key_reused", "{vi}");
        assert!(vi["message"].as_str().unwrap().contains("request khác"), "{vi}");
        let groups = get(&app, "/api/v1/organizations/groups").await;
        assert_eq!(groups["data"].as_array().unwrap().len(), 1, "{groups}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn precondition_failed_qua_mcp_noi_ve_version() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let admin = client(&app, ADMIN, &[]);
        // `version` đúng, có hay không có ngoặc kép như trong `ETag`: sửa được.
        let current = PROBE_VERSION.to_string();
        succeeded(&call(&admin, "probe.update", json!({"version": current})).await);
        let quoted = format!("\"{current}\"");
        succeeded(&call(&admin, "probe.update", json!({"version": quoted})).await);
        // `version` cũ: lỗi nói về `version` (không nhắc header `If-Match` của REST), cả hai ngôn ngữ.
        let stale = json!({"version": "1"});
        let en = failure(&call(&admin, "probe.update", stale.clone()).await);
        assert_eq!(en["code"], "precondition_failed", "{en}");
        let en_message = en["message"].as_str().unwrap();
        assert!(en_message.contains("version") && !en_message.contains("If-Match"), "{en}");
        let vi_client = client(&app, ADMIN, &[("accept-language", "vi")]);
        let vi = failure(&call(&vi_client, "probe.update", stale).await);
        assert_eq!(vi["code"], "precondition_failed", "{vi}");
        let vi_message = vi["message"].as_str().unwrap();
        assert!(vi_message.contains("version") && !vi_message.contains("If-Match"), "{vi}");
        assert_ne!(vi_message, en_message, "{vi}");
    })
    .await
    .unwrap();
}
