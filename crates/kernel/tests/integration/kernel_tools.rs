//! Tool MCP của kernel cho REST đã có (job, hộp việc, tìm, bản ghi, cảnh báo): mỗi tool gọi đúng service của
//! REST, nên trả cùng kết quả, cùng lỗi, cùng tham số trang.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};

#[tokio::test]
async fn tool_kernel_tra_dung_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ops", 1, &["kernel.jobs.read", "kernel.jobs.manage", "kernel.tenants.read"])
            .user("clerk", 2, &[])
            .build()
            .await
            .unwrap();
        let rest =
            async |uri: &str, who: &str| app.get(uri).token(who).send().await.unwrap().json();
        let ops = app.mcp("ops").await.unwrap();
        let clerk = app.mcp("clerk").await.unwrap();
        let call =
            async |client: &autoxide_testkit::mcp::McpClient, name: &str, arguments: Value| {
                client.call_tool(tool(name, arguments)).await.unwrap().structured_content.unwrap()
            };

        // Danh sách job: cùng trang, cùng `pagination`, cùng lỗi tham số (báo một lần).
        let listed = call(&ops, "kernel.list_jobs", json!({"limit": 5})).await;
        assert_eq!(listed, rest("/api/v1/kernel/jobs?limit=5", "ops").await);
        let wrong = call(&ops, "kernel.list_jobs", json!({"status": "lost", "limit": 0})).await;
        assert_eq!(wrong["code"], "validation_failed", "{wrong}");
        assert_eq!(wrong["errors"].as_array().unwrap().len(), 2, "{wrong}");
        let missing = uuid::Uuid::now_v7();
        let got = call(&ops, "kernel.get_job", json!({"id": missing})).await;
        assert_eq!(got["code"], "kernel.job_not_found", "{got}");
        let retried = call(&ops, "kernel.retry_job", json!({"id": missing})).await;
        assert_eq!(retried["code"], "kernel.job_not_found", "{retried}");
        // Thiếu `kernel.jobs.manage`: tool không có trong danh sách của người gọi, gọi thì bị từ chối.
        let denied = clerk.call_tool(tool("kernel.retry_job", json!({"id": missing}))).await;
        assert!(denied.is_err(), "{denied:?}");

        // Hộp việc, tìm kiếm, loại bản ghi: cùng dữ liệu với REST.
        let work = call(&ops, "kernel.list_work", json!({"limit": 10})).await;
        assert_eq!(work, rest("/api/v1/kernel/work?limit=10", "ops").await);
        let too_many = call(&ops, "kernel.list_work", json!({"limit": 500})).await;
        assert_eq!(too_many["code"], "validation_failed", "{too_many}");
        let counts = call(&ops, "kernel.count_work", json!({})).await;
        assert_eq!(counts, rest("/api/v1/kernel/work/counts", "ops").await);
        let found = call(&ops, "kernel.find_records", json!({"q": "hello"})).await;
        assert_eq!(found, rest("/api/v1/kernel/find?q=hello", "ops").await);
        let short = call(&ops, "kernel.find_records", json!({"q": "h"})).await;
        assert_eq!(short["errors"][0]["field"], "q", "{short}");
        let types = call(&ops, "kernel.list_record_types", json!({})).await;
        assert_eq!(types, rest("/api/v1/kernel/records/types", "ops").await);
        let activity =
            call(&ops, "kernel.get_record_activity", json!({"kind": "demo.thing", "id": "1"}))
                .await;
        assert_eq!(activity["code"], "kernel.record_not_found", "{activity}");

        // Cảnh báo vận hành: cùng kết quả, cùng chặn người không có quyền.
        let alerts = call(&ops, "kernel.list_ops_alerts", json!({})).await;
        let from_rest = rest("/api/v1/kernel/ops/alerts", "ops").await;
        assert_eq!(alerts["data"]["alerts"], from_rest["data"]["alerts"], "{alerts}");
        let refused = clerk.call_tool(tool("kernel.list_ops_alerts", json!({}))).await;
        assert!(refused.is_err(), "{refused:?}");
        ops.cancel().await.unwrap();
        clerk.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Sổ lịch sử giả (thay module `audit`): mỗi bản ghi có hai dòng.
struct TwoLines(autoxide_kernel::time::Timestamp);

#[async_trait::async_trait]
impl autoxide_kernel::unstable::resource::RecordHistory for TwoLines {
    async fn history_page(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
        _: &autoxide_kernel::access::Principal,
        subject: &str,
        _: &[&'static str],
        page: &autoxide_kernel::pagination::PageRequest,
        _: autoxide_kernel::i18n::Language,
    ) -> Result<
        autoxide_kernel::pagination::Page<autoxide_kernel::unstable::resource::HistoryLine>,
        autoxide_kernel::error::Error,
    > {
        use autoxide_kernel::unstable::resource::HistoryLine;
        let at = self.0;
        let lines = vec![
            HistoryLine::new(uuid::Uuid::from_u128(2), at, format!("{subject} renamed")),
            HistoryLine::new(uuid::Uuid::from_u128(1), at, format!("{subject} created")),
        ];
        autoxide_kernel::pagination::page_of(lines, |line| line.id.to_string(), page)
    }
}

struct Everything;

#[async_trait::async_trait]
impl autoxide_kernel::resource::ResourceResolver for Everything {
    async fn resolve(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
        _: &autoxide_kernel::access::Principal,
        ids: &[String],
        _: autoxide_kernel::i18n::Language,
    ) -> Result<
        std::collections::HashMap<String, autoxide_kernel::resource::Resource>,
        autoxide_kernel::error::Error,
    > {
        let probe = |id: &String| autoxide_kernel::resource::Resource::new(format!("Probe {id}"));
        Ok(ids.iter().map(|id| (id.clone(), probe(id))).collect())
    }
}

struct Probe;

impl autoxide_kernel::module::Module for Probe {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new("probe", "")
            .permissions([autoxide_kernel::access::Permission::new("probe.read", "Read probes.")])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.resource_type("probe.item", std::sync::Arc::new(Everything))?;
        context.provide::<dyn autoxide_kernel::unstable::resource::RecordHistory>(
            std::sync::Arc::new(TwoLines(autoxide_kernel::time::Timestamp::now())),
        )
    }
}

#[tokio::test]
async fn tool_hoat_dong_ban_ghi_tra_dung_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("reader", 1, &["probe.read"])
            .module(Probe)
            .build()
            .await
            .unwrap();
        let mcp = app.mcp("reader").await.unwrap();
        let result = mcp
            .call_tool(tool(
                "kernel.get_record_activity",
                json!({"kind": "probe.item", "id": "x1", "limit": 1}),
            ))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false), "{result:?}");
        let from_tool = result.structured_content.unwrap();
        assert_eq!(from_tool["data"][0]["action"], "probe.item:x1 renamed", "{from_tool}");
        let from_rest = app
            .get("/api/v1/kernel/records/probe.item/x1/activity?limit=1")
            .token("reader")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(from_tool, from_rest);
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
