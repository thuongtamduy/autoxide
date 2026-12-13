//! Hộp việc: gom từ các nguồn người gọi có permission, sắp theo mức gấp rồi hạn; nguồn
//! chậm bị bỏ qua và ghi vào `incomplete`; số đếm theo nguồn kèm tổng `work`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};

const DEMO_REVIEW: Permission = Permission::new("demo.review", "Review demo things.");
const DEMO_SLOW: Permission = Permission::new("demo.slow", "See the slow source.");

struct Waiting;

#[async_trait::async_trait]
impl WorkSource for Waiting {
    fn id(&self) -> &'static str {
        "demo.waiting"
    }

    fn permission(&self) -> Permission {
        DEMO_REVIEW
    }

    async fn count(&self, _: &TenantContext, _: &Principal, _: OrgTarget) -> Result<u64, Error> {
        Ok(3)
    }

    async fn items(
        &self,
        _: &TenantContext,
        _: &Principal,
        _: OrgTarget,
        _: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        let due = |day: i8| Some(Date::new(2026, 1, day).unwrap().start_of_day_utc());
        Ok(vec![
            WorkItem::new("later", Severity::Attention, "Check {name}", "demo.list")
                .param("name", "B")
                .due_at(due(9)),
            WorkItem::new("info", Severity::Info, "Check {name}", "demo.list").param("name", "C"),
            WorkItem::new("block", Severity::Blocking, "Check {name}", "demo.list")
                .param("name", "A"),
            WorkItem::new("soon", Severity::Attention, "Check {name}", "demo.list")
                .param("name", "D")
                .due_at(due(2)),
        ])
    }
}

/// Nguồn quá hạn giờ: không làm hỏng hộp.
struct Slow;

#[async_trait::async_trait]
impl WorkSource for Slow {
    fn id(&self) -> &'static str {
        "demo.slow"
    }

    fn permission(&self) -> Permission {
        DEMO_SLOW
    }

    async fn count(&self, _: &TenantContext, _: &Principal, _: OrgTarget) -> Result<u64, Error> {
        // Không bao giờ trả lời kịp: nguồn chỉ có thể bị bỏ vì quá trần.
        tokio::time::sleep(Duration::from_secs(600)).await;
        Ok(1)
    }

    async fn items(
        &self,
        _: &TenantContext,
        _: &Principal,
        _: OrgTarget,
        _: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        // Không bao giờ trả lời kịp: nguồn chỉ có thể bị bỏ vì quá trần.
        tokio::time::sleep(Duration::from_secs(600)).await;
        Ok(Vec::new())
    }
}

struct Demo;

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").permissions([DEMO_REVIEW, DEMO_SLOW])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn autoxide_kernel::unstable::work::WorkSource>(Arc::new(Waiting))?;
        context.contribute::<dyn autoxide_kernel::unstable::work::WorkSource>(Arc::new(Slow))
    }
}

#[tokio::test]
async fn hop_viec_gom_sap_va_bo_nguon_cham() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            // Trần ngắn hơn mặc định của testkit (60 s) để nguồn chậm bị bỏ; vẫn đủ rộng cho nguồn nhanh khi máy
            // bận.
            .setting("AUTOXIDE_SOURCE_TIMEOUT_MS", "5000")
            .user("reviewer", 1, &["demo.review", "demo.slow"])
            .user("nobody", 2, &[])
            .module(Demo)
            .build()
            .await
            .unwrap();

        let answer = app.get("/api/v1/kernel/work").token("reviewer").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        let body = answer.json();
        let keys: Vec<&str> = body["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["key"].as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            ["demo.waiting:block", "demo.waiting:soon", "demo.waiting:later", "demo.waiting:info"]
        );
        assert_eq!(body["data"]["items"][0]["title"], "Check A");
        assert_eq!(body["data"]["items"][0]["target"]["screen"], "demo.list");
        assert_eq!(body["data"]["incomplete"], serde_json::json!(["demo.slow"]));

        let counts =
            app.get("/api/v1/kernel/work/counts").token("reviewer").send().await.unwrap().json();
        assert_eq!(counts["data"]["counts"]["demo.waiting"], 3);
        assert_eq!(counts["data"]["counts"]["work"], 3);
        assert_eq!(counts["data"]["incomplete"], serde_json::json!(["demo.slow"]));

        let none = app.get("/api/v1/kernel/work").token("nobody").send().await.unwrap().json();
        assert_eq!(none["data"]["items"], serde_json::json!([]), "không có permission của nguồn");
        let bad = app.get("/api/v1/kernel/work?limit=0").token("reviewer").send().await.unwrap();
        assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Nguồn đếm số lần được hỏi: lần đếm thứ n trả n.
struct Counted(Arc<std::sync::atomic::AtomicU64>);

#[async_trait::async_trait]
impl WorkSource for Counted {
    fn id(&self) -> &'static str {
        "demo.counted"
    }

    fn permission(&self) -> Permission {
        DEMO_REVIEW
    }

    async fn count(&self, _: &TenantContext, _: &Principal, _: OrgTarget) -> Result<u64, Error> {
        Ok(self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1)
    }

    async fn items(
        &self,
        _: &TenantContext,
        _: &Principal,
        _: OrgTarget,
        _: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        Ok(vec![
            WorkItem::new("one", Severity::Info, "Check {name}", "demo.list").param("name", "A"),
        ])
    }
}

struct Translated(Arc<std::sync::atomic::AtomicU64>);

impl Module for Translated {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "")
            .permissions([DEMO_REVIEW])
            .translation("vi", r#"{"text:Check {name}": "Kiểm tra {name}"}"#)
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn autoxide_kernel::unstable::work::WorkSource>(Arc::new(Counted(
            self.0.clone(),
        )))
    }
}

// REST và MCP dùng chung một bộ nhớ đếm (10 giây): đếm qua REST rồi qua MCP chỉ hỏi nguồn một lần. Tool MCP trả câu
// theo `Accept-Language` của request MCP như REST.
#[tokio::test]
async fn rest_va_mcp_chung_bo_dem_va_cung_ngon_ngu() {
    TestDatabase::run(async |test| {
        let asked = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let app = TestApp::builder(test)
            .user("reviewer", 1, &["demo.review"])
            .module(Translated(asked.clone()))
            .build()
            .await
            .unwrap();
        let rest =
            app.get("/api/v1/kernel/work/counts").token("reviewer").send().await.unwrap().json();
        assert_eq!(rest["data"]["counts"]["demo.counted"], 1, "{rest}");
        let mcp = app.mcp("reviewer").await.unwrap();
        let call = async |client: &autoxide_testkit::mcp::McpClient, name: &str| {
            client
                .call_tool(autoxide_testkit::tool(name, serde_json::json!({})))
                .await
                .unwrap()
                .structured_content
                .unwrap()
        };
        let counted = call(&mcp, "kernel.count_work").await;
        assert_eq!(counted["data"]["counts"]["demo.counted"], 1, "{counted}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "nguồn chỉ bị hỏi một lần");

        let english = call(&mcp, "kernel.list_work").await;
        assert_eq!(english["data"]["items"][0]["title"], "Check A", "{english}");
        let vietnamese = app.mcp("reviewer").await.unwrap().with_header("accept-language", "vi");
        let translated = call(&vietnamese, "kernel.list_work").await;
        assert_eq!(translated["data"]["items"][0]["title"], "Kiểm tra A", "{translated}");
        let rest = app
            .get("/api/v1/kernel/work")
            .token("reviewer")
            .header("accept-language", "vi")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(rest["data"]["items"][0]["title"], "Kiểm tra A", "{rest}");
    })
    .await
    .unwrap();
}

// Bộ nhớ đếm khoá theo quyền của credential, không chỉ theo người: API key thiếu quyền của cùng một người, hỏi ngay sau
// phiên đăng nhập đủ quyền, không nhận số đếm của nguồn nó không được xem.
#[tokio::test]
async fn hai_credential_khac_quyen_khong_chung_so_dem() {
    TestDatabase::run(async |test| {
        let asked = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let app = TestApp::builder(test)
            .user("session", 1, &["demo.review"])
            .principal(
                "key",
                Principal::new(uuid::Uuid::from_u128(1), Vec::<String>::new())
                    .via_api_key(uuid::Uuid::from_u128(77)),
            )
            .module(Translated(asked.clone()))
            .build()
            .await
            .unwrap();
        let full =
            app.get("/api/v1/kernel/work/counts").token("session").send().await.unwrap().json();
        assert_eq!(full["data"]["counts"]["demo.counted"], 1, "{full}");
        let narrow =
            app.get("/api/v1/kernel/work/counts").token("key").send().await.unwrap().json();
        assert!(narrow["data"]["counts"].get("demo.counted").is_none(), "{narrow}");
        assert_eq!(narrow["data"]["counts"]["work"], 0, "{narrow}");
        // Cùng credential hỏi lại: vẫn dùng bộ nhớ (nguồn chỉ bị hỏi một lần).
        let again =
            app.get("/api/v1/kernel/work/counts").token("session").send().await.unwrap().json();
        assert_eq!(again["data"]["counts"]["demo.counted"], 1, "{again}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}
