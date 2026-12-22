//! Task MCP (extension `io.modelcontextprotocol/tasks`, đặc tả 2026-07-28): tool chạy nền trả task cho client
//! khai extension; `tasks/get` đọc lại bằng tool trạng thái, `tasks/cancel` gọi tool huỷ — đều như người gọi, qua
//! cùng chốt permission với `tools/call`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::mcp::Background;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

const RUN: Permission = Permission::new("work.run", "Run background work.");

type Board = Arc<Mutex<HashMap<Uuid, String>>>;

/// A background work.
#[derive(Debug, Clone, Serialize, ToSchema)]
struct Work {
    /// Id of the work.
    id: Uuid,
    /// `running`, `done`, `broken` or `cancelled`.
    status: String,
}

/// A work to act on.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
struct WorkId {
    /// Id of the work.
    id: Uuid,
}

struct Works(Board);

impl Module for Works {
    fn manifest(&self) -> Manifest {
        Manifest::new("work", "").permissions([RUN])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.tools(work_tools(&self.0))?;
        Ok(())
    }
}

/// Tool của `Works` (cả `OldStatus` dùng lại).
fn work_tools(board: &Board) -> Vec<Tool> {
    let board = board.clone();

    let (start, get, cancel) = (board.clone(), board.clone(), board.clone());
    vec![
        Tool::new("start", "Start a work.", move |_: TenantContext, _: Principal, _: NoInput| {
            let board = start.clone();
            async move {
                let id = Uuid::now_v7();
                board.lock().unwrap().insert(id, "running".to_owned());
                Ok::<_, Error>(Work { id, status: "running".to_owned() })
            }
        })
        .requires(RUN)
        .runs_in_background(
            Background::new("get", "status", |work| Some(json!({"id": work.get("id")?})))
                .working(&["running"])
                .completed(&["done"])
                .cancelled(&["cancelled"])
                .cancel_with("cancel"),
        ),
        Tool::new("get", "Get a work.", move |_: TenantContext, _: Principal, input: WorkId| {
            let board = get.clone();
            async move {
                let status = board
                    .lock()
                    .unwrap()
                    .get(&input.id)
                    .cloned()
                    .ok_or_else(|| Error::not_found("work.not_found", "No such work."))?;
                Ok::<_, Error>(Work { id: input.id, status })
            }
        })
        .requires(RUN)
        .read_only(),
        Tool::new(
            "cancel",
            "Cancel a work.",
            move |_: TenantContext, _: Principal, input: WorkId| {
                let board = cancel.clone();
                async move {
                    board.lock().unwrap().insert(input.id, "cancelled".to_owned());
                    Ok::<_, Error>(Work { id: input.id, status: "cancelled".to_owned() })
                }
            },
        )
        .requires(RUN)
        .idempotent(),
    ]
}

/// `Bearer runner` có `work.run`; `Bearer other` không có permission nào.
struct FakeAuthenticator;

#[async_trait::async_trait]
impl Authenticator for FakeAuthenticator {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        _: &autoxide_kernel::unstable::tenancy::TenantHint,
    ) -> Result<Principal, Error> {
        match authorization {
            Some("Bearer runner") => Ok(Principal::new(Uuid::nil(), ["work.run".to_owned()])),
            Some("Bearer other") => Ok(Principal::new(Uuid::max(), [])),
            _ => Err(Error::unauthenticated("invalid_token", "The token is not valid.")),
        }
    }
}

async fn router(test: &TestDatabase, board: Board) -> axum::Router {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = HttpConfig::read(&mut reader);
    let database = DatabaseConfig::read(&mut reader);
    let (config, database) = reader
        .finish(config.and_then(|config| database.map(|database| (config, database))))
        .unwrap()
        .0;
    let database = Database::connect(&database).await.unwrap();
    let mut modules = Modules::new(vec![Box::new(Works(board))]).unwrap();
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

fn with_tasks(client: McpClient) -> McpClient {
    client.with_client_capabilities(json!({"extensions": {"io.modelcontextprotocol/tasks": {}}}))
}

async fn start(client: &McpClient) -> Value {
    client.request("tools/call", json!({"name": "work.start"})).await.unwrap()
}

async fn get(client: &McpClient, id: &str) -> Result<Value, autoxide_testkit::mcp::McpClientError> {
    client.request("tasks/get", json!({"taskId": id})).await
}

#[tokio::test]
async fn tool_chay_nen_tra_task_doc_lai_va_huy_duoc() {
    TestDatabase::run(async |test| {
        let board = Board::default();
        let router = router(test, board.clone()).await;
        let plain = McpClient::new(
            autoxide_kernel::unstable::http::AppRouter::from_axum(router.clone()),
            "/mcp",
            Some("runner"),
        );
        let runner = with_tasks(McpClient::new(
            autoxide_kernel::unstable::http::AppRouter::from_axum(router.clone()),
            "/mcp",
            Some("runner"),
        ));

        // Máy chủ khai extension; client không khai thì nhận kết quả như cũ.
        let discovered = plain.discover().await.unwrap();
        assert!(
            discovered["capabilities"]["extensions"]["io.modelcontextprotocol/tasks"].is_object()
        );
        let result = start(&plain).await;
        assert_eq!(result["structuredContent"]["data"]["status"], "running");
        assert!(result.get("resultType").is_none(), "{result}");

        // Client khai extension: nhận task.
        let task = start(&runner).await;
        assert_eq!(task["resultType"], "task", "{task}");
        assert_eq!(task["status"], "working");
        assert_eq!(task["pollIntervalMs"], 2000);
        let id = task["taskId"].as_str().unwrap().to_owned();
        let polled = get(&runner, &id).await.unwrap();
        assert_eq!(polled["status"], "working");
        assert_eq!(polled["createdAt"], task["createdAt"]);

        // Việc xong: `result` là kết quả `tools/call` (envelope như REST).
        for status in board.lock().unwrap().values_mut() {
            *status = "done".to_owned();
        }
        let done = get(&runner, &id).await.unwrap();
        assert_eq!(done["status"], "completed", "{done}");
        assert_eq!(done["result"]["structuredContent"]["data"]["status"], "done");
        assert_eq!(done["result"]["isError"], false);
        // Chữ người dùng cuối có thể nhập (`status` là chuỗi tự do theo schema) được đánh dấu như kết quả
        // `tools/call` của tool trạng thái: `_meta` cho chương trình và lời dặn cho mô hình (chống prompt injection).
        let direct = plain
            .request("tools/call", json!({"name": "work.get", "arguments": {"id": done["result"]["structuredContent"]["data"]["id"]}}))
            .await
            .unwrap();
        assert_eq!(done["result"]["_meta"]["autoxide/untrusted"], json!({"paths": ["/data/status"]}));
        assert_eq!(done["result"]["_meta"], direct["_meta"]);
        assert_eq!(done["result"]["content"], direct["content"]);

        // Huỷ: ack rỗng, rồi `cancelled`.
        let second = start(&runner).await;
        let second = second["taskId"].as_str().unwrap().to_owned();
        let cancelled = runner.request("tasks/cancel", json!({"taskId": second})).await.unwrap();
        assert_eq!(cancelled, json!({}));
        assert_eq!(get(&runner, &second).await.unwrap()["status"], "cancelled");

        // Việc hỏng: task `completed` với kết quả lỗi (như một lời gọi tool lỗi), không phải `failed`.
        for status in board.lock().unwrap().values_mut() {
            *status = "broken".to_owned();
        }
        let failed = get(&runner, &id).await.unwrap();
        assert_eq!(failed["status"], "completed", "{failed}");
        assert_eq!(failed["result"]["isError"], true);
        let body: Value =
            serde_json::from_str(failed["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["code"], "background_failed");
        assert_eq!(body["state"]["data"]["status"], "broken");
        // Trạng thái cuối nằm trong thân lỗi: đánh dấu theo đường dẫn trong thân đó.
        assert_eq!(
            failed["result"]["_meta"]["autoxide/untrusted"],
            json!({"paths": ["/message", "/state/data/status"]})
        );
        let note = &failed["result"]["content"][1];
        assert_eq!(note["annotations"]["audience"], json!(["assistant"]), "{failed}");
        assert!(note["text"].as_str().unwrap().contains("`/state/data/status`"), "{note}");

        // Người không có permission, hay id giả: như task không tồn tại.
        let other = with_tasks(McpClient::new(
            autoxide_kernel::unstable::http::AppRouter::from_axum(router.clone()),
            "/mcp",
            Some("other"),
        ));
        let refused = get(&other, &id).await.unwrap_err();
        assert_eq!(refused.error.unwrap()["code"], -32602);
        let forged = get(&runner, "bm90LWEtdGFzaw").await.unwrap_err();
        assert_eq!(forged.error.unwrap()["code"], -32602);
        let update = runner.request("tasks/update", json!({"taskId": id})).await.unwrap_err();
        assert_eq!(update.error.unwrap()["code"], -32602);
        // Client không khai extension: -32021.
        let undeclared = get(&plain, &id).await.unwrap_err();
        assert_eq!(undeclared.error.unwrap()["code"], -32021);
        // Huỷ việc đã xong: vẫn ack (huỷ là "hợp tác").
        assert_eq!(runner.request("tasks/cancel", json!({"taskId": id})).await.unwrap(), json!({}));

        // Bản cũ không có extension này.
        let legacy = McpClient::legacy(
            autoxide_kernel::unstable::http::AppRouter::from_axum(router),
            "/mcp",
            Some("runner"),
            "2025-11-25",
        )
        .await
        .unwrap();
        let missing = legacy.request("tasks/get", json!({"taskId": id})).await.unwrap_err();
        assert_eq!(missing.error.unwrap()["code"], -32601);
    })
    .await
    .unwrap();
}

/// Như `Works`, nhưng tool trạng thái `get` bị khai deprecated.
struct OldStatus(Board);

impl Module for OldStatus {
    fn manifest(&self) -> Manifest {
        Manifest::new("work", "").permissions([RUN]).deprecations([http::Deprecation::tool(
            "get",
            "2026-12-01",
        )
        .successor("cancel")])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.tools(work_tools(&self.0))?;
        Ok(())
    }
}

/// Task gọi tool trạng thái thay người gọi nên client không thấy cảnh báo deprecation của nó; tới hạn bỏ thì task
/// hỏng. Khởi động báo lỗi: người viết module phải trỏ `Background` sang tool dùng thay trước.
#[tokio::test]
async fn tool_trang_thai_deprecated_bi_chan_luc_khoi_dong() {
    TestDatabase::run(async |test| {
        let modules = started(test, vec![Box::new(OldStatus(Board::default()))]).await;
        let error = modules.tools().unwrap_err().to_string();
        assert!(
            error.contains("runs in the background with tool `get`, which is deprecated"),
            "{error}"
        );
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

/// Khách chỉ đọc: `tasks/cancel` được ack (huỷ là "hợp tác") nhưng tool huỷ chưa chạy; ack đó không bị giữ theo
/// `Idempotency-Key` — khách ghi lại được thì cùng key huỷ thật.
#[tokio::test]
async fn huy_khi_khach_chi_doc_khong_bi_giu_theo_key() {
    TestDatabase::run(async |test| {
        let board = Board::default();
        let app = TestApp::builder(test)
            .tenant("acme")
            .user("platform", 1, &["kernel.tenants.manage", "kernel.tenants.read"])
            .user_in("acme", "runner", 2, &["work.run"])
            .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
            .module(Works(board.clone()))
            .build()
            .await
            .unwrap();
        let path = format!("/api/v1/kernel/tenants/{}", app.tenant("acme").await.unwrap().id());
        let read_only = async |on: bool| {
            let change = app.patch(&path).token("platform").json(json!({"read_only": on}));
            assert_eq!(change.send().await.unwrap().status_code(), StatusCode::OK);
        };
        let task = start(&with_tasks(app.mcp("runner").await.unwrap())).await;
        let task = json!({"taskId": task["taskId"]});
        let key = Uuid::now_v7().to_string();
        let runner = with_tasks(app.mcp("runner").await.unwrap());
        let runner = runner.with_header("Idempotency-Key", &key);

        let status = || board.lock().unwrap().values().next().cloned().unwrap();
        read_only(true).await;
        assert_eq!(runner.request("tasks/cancel", task.clone()).await.unwrap(), json!({}));
        assert_eq!(status(), "running");
        read_only(false).await;
        assert_eq!(runner.request("tasks/cancel", task).await.unwrap(), json!({}));
        assert_eq!(status(), "cancelled");
    })
    .await
    .unwrap();
}
