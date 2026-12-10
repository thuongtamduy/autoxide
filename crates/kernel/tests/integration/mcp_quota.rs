//! Hạn mức `kernel.api_requests` của MCP: `resources/read` và `prompts/get` đi chung đường tính với `tools/call`
//! — khách hết lượng của kỳ thì cả ba lệnh trả `quota_exhausted`; module ngoài gói vẫn trả `module_not_enabled`.
//! Cùng file: lỗi tạm của tool (giới hạn, máy chủ lỗi) không bị lớp idempotency giữ như kết quả cuối.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::{McpResource, NoInput, Prompt, PromptMessage, Tool};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

const SHOP_READ: Permission = Permission::new("shop.read", "See the shop.");

/// Số lần tool `shop.flaky` đã chạy (chỉ một test dùng tool này).
static FLAKY_RUNS: AtomicUsize = AtomicUsize::new(0);

struct Shop;

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions([SHOP_READ])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.tools([Tool::new(
            "peek",
            "Do nothing.",
            |_: TenantContext, _: Principal, _: NoInput| async move { Ok::<_, Error>(true) },
        )
        .read_only()
        .requires(SHOP_READ)])?;
        // Lần đầu máy chủ tạm lỗi (503), các lần sau chạy được.
        context.tools([Tool::new(
            "flaky",
            "Fail once, then work.",
            |_: TenantContext, _: Principal, _: NoInput| async move {
                if FLAKY_RUNS.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(Error::unavailable("shop.busy", "Busy, try again."));
                }
                Ok::<_, Error>(true)
            },
        )
        .requires(SHOP_READ)])?;
        // Tool trả secret, lần nào cũng từ chối (lỗi cuối, không tạm).
        context.tools([Tool::new(
            "mint",
            "Refuse to mint a secret.",
            |_: TenantContext, _: Principal, _: NoInput| async move {
                Err::<bool, _>(Error::conflict("shop.closed", "The shop is closed."))
            },
        )
        .returns_secret()
        .requires(SHOP_READ)])?;
        context.mcp_resource(
            McpResource::text("about", "About", "What the shop is.", "text/markdown", "# Shop")
                .requires(SHOP_READ),
        )?;
        context.prompt(
            Prompt::new("look", "Look at the shop.", |_| {
                Ok(vec![PromptMessage::User("Look.".to_owned())])
            })
            .uses("peek"),
        )?;
        Ok(())
    }
}

/// Gói của mọi khách: bật `shop`; `record_usage` lỗi nếu `exhausted` (hết lượng request của kỳ).
struct Plan {
    exhausted: bool,
}

#[async_trait::async_trait]
impl Entitlements for Plan {
    async fn snapshot(&self, _tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default().enable_module("shop")))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        if self.exhausted {
            Err(autoxide_kernel::unstable::entitlement::quota_exhausted("kernel.api_requests", 600))
        } else {
            Ok(())
        }
    }
}

async fn app(test: &TestDatabase, exhausted: bool) -> TestApp {
    let plan: Arc<dyn Entitlements> = Arc::new(Plan { exhausted });
    TestApp::builder(test)
        .tenant("acme")
        .user_in("acme", "clerk", 2, &["shop.read"])
        .provide::<dyn Entitlements>(plan)
        .module(Shop)
        .build()
        .await
        .unwrap()
}

fn text_of(answer: Result<serde_json::Value, impl std::fmt::Debug>) -> String {
    match answer {
        Ok(result) => result.to_string(),
        Err(error) => format!("{error:?}"),
    }
}

/// Ba lệnh MCP đọc/gọi của module `shop`.
const REQUESTS: [(&str, &str); 3] = [
    ("tools/call", r#"{"name":"shop.peek","arguments":{}}"#),
    ("resources/read", r#"{"uri":"autoxide://shop/about"}"#),
    ("prompts/get", r#"{"name":"shop.look"}"#),
];

#[tokio::test]
async fn con_han_muc_thi_ca_ba_lenh_chay() {
    TestDatabase::run(async |test| {
        let app = app(test, false).await;
        let mcp = app.mcp("clerk").await.unwrap();
        for (method, params) in REQUESTS {
            let params: serde_json::Value = serde_json::from_str(params).unwrap();
            let text = text_of(mcp.request(method, params).await);
            assert!(!text.contains("quota_exhausted"), "{method}: {text}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_han_muc_thi_resources_read_va_prompts_get_bi_tu_choi_nhu_tools_call() {
    TestDatabase::run(async |test| {
        let app = app(test, true).await;
        let mcp = app.mcp("clerk").await.unwrap();
        // Một request được đếm, rồi ghi lượng dùng: khách hết lượng của kỳ.
        mcp.request("resources/read", json!({"uri": "autoxide://shop/about"})).await.unwrap();
        app.modules().entitlements().flush_usage("test", 1).await;
        for (method, params) in REQUESTS {
            let params: serde_json::Value = serde_json::from_str(params).unwrap();
            let text = text_of(mcp.request(method, params).await);
            assert!(text.contains("quota_exhausted"), "{method}: {text}");
        }
    })
    .await
    .unwrap();
}

/// Giới hạn request theo khách (2 request, burst 2): `resources/read` và `prompts/get` ăn chung ngân sách với
/// `tools/call`; request thứ ba trong cùng phút bị từ chối với mã giới hạn của khách.
#[tokio::test]
async fn gioi_han_theo_khach_tinh_ca_resources_read_va_prompts_get() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE", "2")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_BURST", "2")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
            .tenant("acme")
            .user_in("acme", "clerk", 2, &["shop.read"])
            .module(Shop)
            .build()
            .await
            .unwrap();
        let mcp = app.mcp("clerk").await.unwrap();
        mcp.request("resources/read", json!({"uri": "autoxide://shop/about"})).await.unwrap();
        mcp.request("prompts/get", json!({"name": "shop.look"})).await.unwrap();
        for (method, params) in REQUESTS {
            let params: serde_json::Value = serde_json::from_str(params).unwrap();
            let text = text_of(mcp.request(method, params).await);
            assert!(text.contains("rate_limited"), "{method}: {text}");
        }
    })
    .await
    .unwrap();
}

/// Tool lỗi tạm (503 bên trong kết quả JSON-RPC, HTTP vẫn 200) với `Idempotency-Key`: lớp idempotency không giữ lỗi đó
/// như kết quả cuối — gửi lại cùng key thì tool chạy thật, như REST với 5xx / 429. Tool trả secret mà lỗi thì lần gửi
/// lại nhận lại đúng lỗi đó, không phải câu "lần đầu đã thành công".
#[tokio::test]
async fn loi_tam_cua_tool_khong_bi_giu_theo_idempotency_key() {
    TestDatabase::run(async |test| {
        FLAKY_RUNS.store(0, Ordering::SeqCst);
        let plan: Arc<dyn Entitlements> = Arc::new(Plan { exhausted: false });
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "clerk", 2, &["shop.read"])
            .provide::<dyn Entitlements>(plan)
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .module(Shop)
            .build()
            .await
            .unwrap();
        let key = uuid::Uuid::now_v7().to_string();
        let mcp = app.mcp("clerk").await.unwrap().with_header("Idempotency-Key", &key);
        let call = json!({"name": "shop.flaky", "arguments": {}});
        let first = text_of(mcp.request("tools/call", call.clone()).await);
        assert!(first.contains("shop.busy"), "{first}");
        let again = mcp.request("tools/call", call).await.unwrap();
        assert_eq!(again["structuredContent"], json!({"data": true}), "{again}");
        assert_eq!(FLAKY_RUNS.load(Ordering::SeqCst), 2);

        let key = uuid::Uuid::now_v7().to_string();
        let mcp = app.mcp("clerk").await.unwrap().with_header("Idempotency-Key", &key);
        let call = json!({"name": "shop.mint", "arguments": {}});
        for _ in 0..2 {
            let text = text_of(mcp.request("tools/call", call.clone()).await);
            assert!(text.contains("shop.closed"), "{text}");
            assert!(!text.contains("idempotency_result_not_kept"), "{text}");
        }
    })
    .await
    .unwrap();
}
