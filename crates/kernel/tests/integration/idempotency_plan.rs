//! Lời từ chối vì một trạng thái gói sẽ qua (`tenant_read_only` khi thuê bao bị khoá chỉ đọc, `module_not_enabled`)
//! không được lớp idempotency giữ như kết quả cuối: gửi lại cùng `Idempotency-Key` sau khi gói đổi thì lệnh chạy thật
//! (hàng đợi ghi ngoại tuyến giữ một key cho mỗi lệnh). Cả REST lẫn MCP. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::response::Data;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

const SHOP_WRITE: Permission = Permission::new("shop.write", "Change the shop.");

/// Số lần lệnh ghi thật sự chạy (REST và tool).
static RUNS: AtomicUsize = AtomicUsize::new(0);

/// Write to the shop.
#[autoxide_kernel::http::endpoint(post, path = "/", permission = "shop.write", responses(
    (status = 200, description = "Written.", body = Data<bool>),
))]
async fn write_shop(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&SHOP_WRITE)?;
    RUNS.fetch_add(1, Ordering::SeqCst);
    Ok(Data { data: true })
}

struct Shop;

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions([SHOP_WRITE])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![write_shop])?;
        context.tools([Tool::new(
            "poke",
            "Change the shop.",
            |_: TenantContext, _: Principal, _: NoInput| async move {
                RUNS.fetch_add(1, Ordering::SeqCst);
                Ok::<_, Error>(true)
            },
        )
        .requires(SHOP_WRITE)])?;
        Ok(())
    }
}

/// Gói đổi được giữa chừng: `locked` → thuê bao chỉ đọc; `missing` → gói chưa có module `shop`.
#[derive(Default)]
struct Plan {
    locked: AtomicBool,
    missing: AtomicBool,
}

#[async_trait::async_trait]
impl Entitlements for Plan {
    async fn snapshot(&self, _tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan = TenantEntitlements::default();
        if !self.missing.load(Ordering::SeqCst) {
            plan = plan.enable_module("shop");
        }
        if self.locked.load(Ordering::SeqCst) {
            plan.access = TenantAccess::ReadOnly;
        }
        Ok(Arc::new(plan))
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
        Ok(())
    }
}

#[tokio::test]
async fn tu_choi_vi_trang_thai_goi_khong_bi_giu_theo_key() {
    TestDatabase::run(async |test| {
        RUNS.store(0, Ordering::SeqCst);
        let plan = Arc::new(Plan::default());
        let entitlements: Arc<dyn Entitlements> = plan.clone();
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "clerk", 2, &["shop.write"])
            .provide::<dyn Entitlements>(entitlements)
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .module(Shop)
            .build()
            .await
            .unwrap();

        for (flag, code) in
            [(&plan.locked, "tenant_read_only"), (&plan.missing, "module_not_enabled")]
        {
            // REST: bị từ chối khi gói ở trạng thái đó, gói đổi lại thì cùng key chạy thật.
            let before = RUNS.load(Ordering::SeqCst);
            let key = uuid::Uuid::now_v7().to_string();
            let send = async || {
                app.post("/api/v1/shop")
                    .token("clerk")
                    .header("autoxide-tenant", "acme")
                    .header("Idempotency-Key", &key)
                    .send()
                    .await
                    .unwrap()
            };
            flag.store(true, Ordering::SeqCst);
            let refused = send().await;
            assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
            assert_eq!(refused.json()["code"], code);
            flag.store(false, Ordering::SeqCst);
            let done = send().await;
            assert_eq!(done.status_code(), StatusCode::OK, "{code}: {}", done.text());
            assert_eq!(RUNS.load(Ordering::SeqCst), before + 1, "{code}");

            // MCP: cùng hành vi cho `tools/call`.
            let key = uuid::Uuid::now_v7().to_string();
            let mcp = app.mcp("clerk").await.unwrap().with_header("Idempotency-Key", &key);
            let call = json!({"name": "shop.poke", "arguments": {}});
            flag.store(true, Ordering::SeqCst);
            let refused = mcp.request("tools/call", call.clone()).await.unwrap();
            assert!(refused.to_string().contains(code), "{refused}");
            flag.store(false, Ordering::SeqCst);
            let done = mcp.request("tools/call", call).await.unwrap();
            assert_eq!(done["structuredContent"], json!({"data": true}), "{code}: {done}");
            assert_eq!(RUNS.load(Ordering::SeqCst), before + 2, "{code}");
        }
    })
    .await
    .unwrap();
}
