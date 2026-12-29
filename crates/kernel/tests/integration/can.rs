//! Giải thích quyền: `POST /api/v1/me/can` trả lý do khớp đúng lỗi mà endpoint thật trả cho cùng người gọi — thiếu
//! permission (`missing_permission`) — và `unknown_permission` cho tên lạ.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::Module;
use autoxide_kernel::response::Data;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

const SHOP_READ: Permission = Permission::new("shop.read", "See the shop.");

/// Read the shop.
#[autoxide_kernel::http::endpoint(get, path = "/", permission = "shop.read", responses(
    (status = 200, description = "Read.", body = Data<bool>),
))]
async fn read_shop(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&SHOP_READ)?;
    Ok(Data { data: true })
}

/// Change the shop.
#[autoxide_kernel::http::endpoint(post, path = "/", permission = "shop.read", responses(
    (status = 200, description = "Changed.", body = Data<bool>),
))]
async fn change_shop(principal: Principal) -> Result<Data<bool>, Error> {
    principal.require(&SHOP_READ)?;
    Ok(Data { data: true })
}

struct Shop;

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions([SHOP_READ])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![read_shop, change_shop])?;
        context.tools([
            tool("peek").requires(SHOP_READ).read_only(),
            tool("poke").requires(SHOP_READ),
        ])?;
        Ok(())
    }
}

/// Tool rỗng của module (chỉ để kiểm các chốt trước khi tool chạy).
fn tool(name: &'static str) -> Tool {
    Tool::new(name, "Do nothing.", |_: TenantContext, _: Principal, _: NoInput| async move {
        Ok::<_, Error>(true)
    })
}

#[tokio::test]
async fn ly_do_khop_loi_that_cua_endpoint() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "clerk", 2, &["shop.read"])
            .user_in("acme", "nobody", 3, &[])
            .module(Shop)
            .build()
            .await
            .unwrap();
        let ask = async |who: &str| {
            app.post("/api/v1/me/can")
                .token(who)
                .header("autoxide-tenant", "acme")
                .json(json!({"checks": [
                    {"permission": "shop.read"},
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
        assert_eq!(answers[1]["reason"], "unknown_permission");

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

/// Lượng request của kỳ đã hết: ghi lượng dùng trả `quota_exhausted`.
struct Exhausted;

#[async_trait::async_trait]
impl Entitlements for Exhausted {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default()))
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
        Err(autoxide_kernel::unstable::entitlement::quota_exhausted("kernel.api_requests", 600))
    }
}

/// Thứ tự lỗi thống nhất giữa REST và MCP: lỗi không tự hết (`tenant_read_only`) trước `quota_exhausted` (429, "thử
/// lại sau"), để agent không chờ hết kỳ rồi vẫn bị từ chối.
#[tokio::test]
async fn loi_khong_tu_het_dung_truoc_het_han_muc_o_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let ledger: Arc<dyn Entitlements> = Arc::new(Exhausted);
        let app = TestApp::builder(test)
            .tenant("acme")
            .user("platform", 1, &["kernel.tenants.manage", "kernel.tenants.read"])
            .user_in("acme", "clerk", 2, &["shop.read"])
            .provide::<dyn Entitlements>(ledger)
            .module(Shop)
            .build()
            .await
            .unwrap();
        let call = async |method: Method| {
            let answer = app
                .request(method, "/api/v1/shop")
                .token("clerk")
                .header("autoxide-tenant", "acme")
                .send()
                .await
                .unwrap();
            answer.json()["code"].as_str().map(str::to_owned)
        };
        // Một request được đếm, rồi ghi lượng dùng: khách hết lượng của kỳ.
        assert_eq!(call(Method::GET).await, None);
        app.modules().entitlements().flush_usage("test", 1).await;
        let path = format!("/api/v1/kernel/tenants/{}", app.tenant("acme").await.unwrap().id());
        let locked = app.patch(&path).token("platform").json(json!({"read_only": true}));
        assert_eq!(locked.send().await.unwrap().status_code(), StatusCode::OK);

        assert_eq!(call(Method::GET).await.as_deref(), Some("quota_exhausted"));
        assert_eq!(call(Method::POST).await.as_deref(), Some("tenant_read_only"));

        let mcp = app.mcp("clerk").await.unwrap();
        let code = async |name: &str| {
            let answer = mcp.request("tools/call", json!({"name": name, "arguments": {}})).await;
            let text = match answer {
                Ok(result) => result.to_string(),
                Err(error) => format!("{:?}", error.error),
            };
            ["quota_exhausted", "tenant_read_only"]
                .into_iter()
                .find(|code| text.contains(code))
                .map(str::to_owned)
        };
        assert_eq!(code("shop.peek").await.as_deref(), Some("quota_exhausted"));
        assert_eq!(code("shop.poke").await.as_deref(), Some("tenant_read_only"));
    })
    .await
    .unwrap();
}
