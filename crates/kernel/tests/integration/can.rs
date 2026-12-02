//! Giải thích quyền (bước 51 P11): `POST /api/v1/me/can` trả lý do khớp đúng lỗi mà endpoint thật
//! trả cho cùng người gọi — module ngoài gói (`module_not_enabled`), thiếu permission
//! (`missing_permission`) — và `unknown_permission` cho tên lạ.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::Module;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_testkit::{TestApp, TestDatabase};
use axum::http::StatusCode;
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

const SHOP_READ: Permission = Permission::new("shop.read", "See the shop.");
const OFF_READ: Permission = Permission::new("off.read", "See the module that is off.");

/// Read the shop.
#[utoipa::path(get, path = "/", extensions(("x-permissions" = json!(["shop.read"]))), responses(
    (status = 200, description = "Read.", body = Data<bool>),
    (status = 403, description = "Missing permission; code `permission_denied`.", body = Problem),
))]
async fn read_shop(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&SHOP_READ)?;
    Ok(Data { data: true })
}

/// Read the module that is off.
#[utoipa::path(get, path = "/", extensions(("x-permissions" = json!(["off.read"]))), responses(
    (status = 200, description = "Read.", body = Data<bool>),
    (status = 403, description = "Missing permission; code `permission_denied`.", body = Problem),
))]
async fn read_off(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&OFF_READ)?;
    Ok(Data { data: true })
}

struct Shop;

impl Module for Shop {
    fn name(&self) -> &'static str {
        "shop"
    }

    fn permissions(&self) -> Vec<Permission> {
        vec![SHOP_READ]
    }

    fn routes(&self) -> OpenApiRouter {
        OpenApiRouter::new().routes(routes!(read_shop))
    }

    fn tools(&self) -> Vec<Tool> {
        vec![peek().requires(SHOP_READ)]
    }
}

/// Tool đọc rỗng của module (chỉ để kiểm các chốt trước khi tool chạy).
fn peek() -> Tool {
    Tool::new("peek", "Do nothing.", |_: TenantContext, _: Principal, _: NoInput| async move {
        Ok::<_, Error>(true)
    })
    .read_only()
}

struct Off;

impl Module for Off {
    fn name(&self) -> &'static str {
        "off"
    }

    fn permissions(&self) -> Vec<Permission> {
        vec![OFF_READ]
    }

    fn routes(&self) -> OpenApiRouter {
        OpenApiRouter::new().routes(routes!(read_off))
    }

    fn tools(&self) -> Vec<Tool> {
        vec![peek().requires(OFF_READ)]
    }
}

/// Gói của mọi khách: chỉ bật `shop`.
struct Plan;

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
        Ok(())
    }
}

#[tokio::test]
async fn ly_do_khop_loi_that_cua_endpoint() {
    TestDatabase::run(async |test| {
        let plan: Arc<dyn Entitlements> = Arc::new(Plan);
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "clerk", 2, &["shop.read", "off.read"])
            .user_in("acme", "nobody", 3, &[])
            .provide::<dyn Entitlements>(plan)
            .module(Shop)
            .module(Off)
            .build()
            .await
            .unwrap();
        let ask = async |who: &str| {
            app.post("/api/v1/me/can")
                .token(who)
                .header("autoxide-tenant", "acme")
                .json(json!({"checks": [
                    {"permission": "shop.read"},
                    {"permission": "off.read"},
                    {"permission": "nope.read"},
                ]}))
                .send()
                .await
                .unwrap()
        };
        let call = async |who: &str, path: &str| {
            app.get(path).token(who).header("autoxide-tenant", "acme").send().await.unwrap()
        };

        let clerk = ask("clerk").await;
        assert_eq!(clerk.status_code(), StatusCode::OK, "{}", clerk.json());
        let answers = clerk.json()["data"].clone();
        assert_eq!(answers[0]["allowed"], true);
        assert_eq!(call("clerk", "/api/v1/shop").await.status_code(), StatusCode::OK);
        assert_eq!(
            (answers[1]["reason"].as_str(), answers[1]["required_module"].as_str()),
            (Some("module_not_enabled"), Some("off"))
        );
        let off = call("clerk", "/api/v1/off").await;
        assert_eq!(off.json()["code"], "module_not_enabled", "{}", off.json());
        assert_eq!(answers[2]["reason"], "unknown_permission");

        let nobody = ask("nobody").await.json()["data"].clone();
        assert_eq!(nobody[0]["reason"], "missing_permission");
        let denied = call("nobody", "/api/v1/shop").await;
        assert_eq!(denied.json()["code"], "permission_denied", "{}", denied.json());

        let empty = app
            .post("/api/v1/me/can")
            .token("clerk")
            .header("autoxide-tenant", "acme")
            .json(json!({"checks": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(empty.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Như `Plan`, nhưng lượng request của kỳ đã hết: ghi lượng dùng trả `quota_exhausted`.
struct Exhausted;

#[async_trait::async_trait]
impl Entitlements for Exhausted {
    async fn snapshot(&self, tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Plan.snapshot(tenant).await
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
        Err(autoxide_kernel::entitlement::quota_exhausted("kernel.api_requests", 600))
    }
}

/// Thứ tự lỗi thống nhất giữa REST và MCP: lỗi không tự hết (`module_not_enabled`, `tenant_read_only`) trước
/// `quota_exhausted` (429, "thử lại sau"). Trước bản vá, REST trả `quota_exhausted` cho module ngoài gói, còn MCP
/// trả `module_not_enabled` — agent chờ hết kỳ rồi vẫn bị từ chối.
#[tokio::test]
async fn loi_khong_tu_het_dung_truoc_het_han_muc_o_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let plan: Arc<dyn Entitlements> = Arc::new(Exhausted);
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "clerk", 2, &["shop.read", "off.read"])
            .provide::<dyn Entitlements>(plan)
            .module(Shop)
            .module(Off)
            .build()
            .await
            .unwrap();
        let call = async |path: &str| {
            let answer = app
                .get(path)
                .token("clerk")
                .header("autoxide-tenant", "acme")
                .send()
                .await
                .unwrap();
            answer.json()["code"].as_str().map(str::to_owned)
        };
        // Một request được đếm, rồi ghi lượng dùng: khách hết lượng của kỳ.
        assert_eq!(call("/api/v1/shop").await, None);
        app.modules().entitlements().flush_usage("test", 1).await;

        assert_eq!(call("/api/v1/shop").await.as_deref(), Some("quota_exhausted"));
        assert_eq!(call("/api/v1/off").await.as_deref(), Some("module_not_enabled"));

        let mcp = app.mcp("clerk").await.unwrap();
        let code = async |name: &str| {
            let answer = mcp.request("tools/call", json!({"name": name, "arguments": {}})).await;
            let text = match answer {
                Ok(result) => result.to_string(),
                Err(error) => format!("{:?}", error.error),
            };
            ["module_not_enabled", "quota_exhausted", "tenant_read_only"]
                .into_iter()
                .find(|code| text.contains(code))
                .map(str::to_owned)
        };
        assert_eq!(code("shop.peek").await.as_deref(), Some("quota_exhausted"));
        assert_eq!(code("off.peek").await.as_deref(), Some("module_not_enabled"));
    })
    .await
    .unwrap();
}
