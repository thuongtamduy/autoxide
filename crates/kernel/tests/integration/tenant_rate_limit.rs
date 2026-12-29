//! Giới hạn request theo khách: khách A gửi quá mức thì 429 `tenant_rate_limited` kèm
//! `Retry-After`; khách B không bị khách A làm nghẽn. Đếm trong bộ nhớ và đếm chung qua database.

use autoxide_kernel::module::Manifest;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::json;

async fn app(test: &TestDatabase, store: &str) -> TestApp {
    TestApp::builder(test)
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE", "2")
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_BURST", "2")
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_STORE", store)
        // Giới hạn theo địa chỉ không là thứ được đo ở đây.
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
        .tenant("a")
        .tenant("b")
        .user_in("a", "owner-a", 1, &["kernel.settings.manage"])
        .user_in("b", "owner-b", 2, &["kernel.settings.manage"])
        .user_in("a", "nobody-a", 3, &[])
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn moi_khach_mot_muc_rieng() {
    for store in ["memory", "database"] {
        TestDatabase::run(async |test| {
            let app = app(test, store).await;
            let get = |token: &'static str| app.get("/api/v1/kernel/settings").token(token).send();
            assert_eq!(get("owner-a").await.unwrap().status_code(), StatusCode::OK, "{store}");
            assert_eq!(get("owner-a").await.unwrap().status_code(), StatusCode::OK, "{store}");
            let limited = get("owner-a").await.unwrap();
            assert_eq!(limited.status_code(), StatusCode::TOO_MANY_REQUESTS, "{store}");
            assert_eq!(limited.json()["code"], "tenant_rate_limited", "{store}");
            assert!(!limited.header("retry-after").is_empty(), "{store}");
            // Chính sách từ chối là `tenant`; đếm qua database thì cửa sổ cố định 60 giây.
            let policy = limited.header("ratelimit-policy");
            assert!(policy.starts_with("\"tenant\";q=2;w="), "{store}: {policy}");
            assert!(limited.header("ratelimit").starts_with("\"tenant\";a=0;w="), "{store}");
            // Khách B vẫn chạy.
            assert_eq!(get("owner-b").await.unwrap().status_code(), StatusCode::OK, "{store}");
        })
        .await
        .unwrap();
    }
}

/// Lớp giới hạn theo khách nằm ngoài lớp permission và chỉ có MỘT lớp: request bị 403
/// vẫn trừ ngân sách của khách, mỗi request đúng một lần — mức 2 thì hai request bị 403, request thứ ba 429.
#[tokio::test]
async fn request_bi_tu_choi_tru_ngan_sach_mot_lan() {
    for store in ["memory", "database"] {
        TestDatabase::run(async |test| {
            let app = app(test, store).await;
            let get = || app.get("/api/v1/kernel/settings").token("nobody-a").send();
            for _ in 0..2 {
                let refused = get().await.unwrap();
                assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{store}");
                assert_eq!(refused.json()["code"], "permission_denied", "{store}");
            }
            let limited = get().await.unwrap();
            assert_eq!(limited.status_code(), StatusCode::TOO_MANY_REQUESTS, "{store}");
            assert_eq!(limited.json()["code"], "tenant_rate_limited", "{store}");
        })
        .await
        .unwrap();
    }
}

/// Request không đăng nhập (hay mang token sai) nêu tên khách `a` bằng `Autoxide-Tenant` không trừ vào hạn mức của
/// `a`: người ngoài không làm cạn được hạn mức của khách; route công khai (và webhook gửi đến, cùng là request không
/// có thông tin xác thực của Autoxide) không bao giờ bị 429 vì khách ở trần.
#[tokio::test]
async fn an_danh_khong_lam_can_han_muc_cua_khach() {
    for store in ["memory", "database"] {
        TestDatabase::run(async |test| {
            let app = app(test, store).await;
            for _ in 0..5 {
                let public = app
                    .get("/api/v1/kernel/client-config")
                    .header("autoxide-tenant", "a")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(public.status_code(), StatusCode::OK, "{store}");
                let forged = app
                    .get("/api/v1/kernel/settings")
                    .header("autoxide-tenant", "a")
                    .header("authorization", "Bearer khong-hop-le")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(forged.status_code(), StatusCode::UNAUTHORIZED, "{store}");
            }
            let get = || app.get("/api/v1/kernel/settings").token("owner-a").send();
            assert_eq!(get().await.unwrap().status_code(), StatusCode::OK, "{store}");
            assert_eq!(get().await.unwrap().status_code(), StatusCode::OK, "{store}");
            // Khách đã ở trần: route công khai vẫn trả lời.
            assert_eq!(
                get().await.unwrap().status_code(),
                StatusCode::TOO_MANY_REQUESTS,
                "{store}"
            );
            let public = app
                .get("/api/v1/kernel/client-config")
                .header("autoxide-tenant", "a")
                .send()
                .await
                .unwrap();
            assert_eq!(public.status_code(), StatusCode::OK, "{store}");
        })
        .await
        .unwrap();
    }
}

/// Lời gọi tool MCP đi qua cùng bộ đếm với REST: hết lượt thì tool trả `tenant_rate_limited`.
#[tokio::test]
async fn tool_mcp_tinh_chung_voi_rest() {
    TestDatabase::run(async |test| {
        let app = app(test, "memory").await;
        let rest = app.get("/api/v1/kernel/settings").token("owner-a").send().await.unwrap();
        assert_eq!(rest.status_code(), StatusCode::OK);
        let mcp = app.mcp("owner-a").await.unwrap();
        let first = mcp.call_tool(tool("kernel.navigation", json!({}))).await.unwrap();
        assert_eq!(first.is_error, Some(false), "{first:?}");
        let second = mcp.call_tool(tool("kernel.navigation", json!({}))).await.unwrap();
        assert_eq!(second.is_error, Some(true), "{second:?}");
        assert_eq!(second.structured_content.unwrap()["code"], "tenant_rate_limited");
        // REST của khách cũng hết lượt; khách `b` không sao.
        let rest = app.get("/api/v1/kernel/settings").token("owner-a").send().await.unwrap();
        assert_eq!(rest.status_code(), StatusCode::TOO_MANY_REQUESTS);
        let other = app.mcp("owner-b").await.unwrap();
        let call = other.call_tool(tool("kernel.navigation", json!({}))).await.unwrap();
        assert_eq!(call.is_error, Some(false), "{call:?}");
    })
    .await
    .unwrap();
}

/// Module nhỏ có một tool hỏi lại người dùng khi thiếu `name` (elicitation dạng form).
struct Asking;

/// Who to greet.
#[derive(Debug, serde::Deserialize, autoxide_kernel::http::Validate, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
struct GreetInput {
    /// The name to greet.
    name: String,
}

/// A greeting.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
struct Greeting {
    /// The greeting.
    text: String,
}

impl autoxide_kernel::module::Module for Asking {
    fn manifest(&self) -> Manifest {
        Manifest::new("ask", "")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.tools([autoxide_kernel::mcp::Tool::new(
            "greet",
            "Greet someone.",
            |_: autoxide_kernel::tenancy::TenantContext,
             _: autoxide_kernel::access::Principal,
             input: GreetInput| async move {
                Ok::<_, autoxide_kernel::error::Error>(Greeting {
                    text: format!("Hello, {}", input.name),
                })
            },
        )
        .for_any_signed_in()
        .read_only()
        .asks_for(&["name"], "Who should I greet?")])?;
        Ok(())
    }
}

/// Lượt trả form hỏi lại (`input_required`) cũng là một request của khách: qua cùng bộ đếm, lượt trả lời chạy tool
/// chỉ đếm một lần; hết lượt thì không hỏi nữa mà trả `tenant_rate_limited`.
#[tokio::test]
async fn form_hoi_lai_cung_tinh_vao_gioi_han() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE", "2")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_TENANT_BURST", "2")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
            .tenant("a")
            .user_in("a", "owner-a", 1, &[])
            .module(Asking)
            .build()
            .await
            .unwrap();
        let mcp =
            app.mcp("owner-a").await.unwrap().with_client_capabilities(json!({"elicitation": {}}));
        let call = json!({"name": "ask.greet", "arguments": {}});
        // Lượt 1: trả form (đếm một lần).
        let asked = mcp.request("tools/call", call.clone()).await.unwrap();
        assert_eq!(asked["resultType"], "input_required", "{asked}");
        // Lượt 2: trả lời form, tool chạy — đếm đúng một lần nữa (đếm hai lần thì lượt này đã bị chặn).
        let answer = json!({
            "name": "ask.greet",
            "arguments": {},
            "inputResponses": {"missing_input": {"action": "accept", "content": {"name": "Ada"}}},
        });
        let greeted = mcp.request("tools/call", answer).await.unwrap();
        assert_eq!(greeted["structuredContent"]["data"]["text"], "Hello, Ada", "{greeted}");
        let limited = mcp.request("tools/call", call).await.unwrap();
        assert_eq!(limited["isError"], true, "{limited}");
        let body: serde_json::Value =
            serde_json::from_str(limited["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["code"], "tenant_rate_limited", "{limited}");
    })
    .await
    .unwrap();
}

/// Hạn mức giả: khách `limited` có `kernel.api_rate_per_minute` = 1; khách khác "không giới hạn" mức này.
struct Rate {
    limited: std::sync::Mutex<Option<autoxide_kernel::tenancy::TenantId>>,
}

#[async_trait::async_trait]
impl autoxide_kernel::unstable::entitlement::Entitlements for Rate {
    async fn snapshot(
        &self,
        tenant: autoxide_kernel::tenancy::TenantId,
    ) -> Result<
        std::sync::Arc<autoxide_kernel::unstable::entitlement::TenantEntitlements>,
        autoxide_kernel::error::Error,
    > {
        let level = (*self.limited.lock().unwrap() == Some(tenant)).then_some(1);
        Ok(std::sync::Arc::new(
            autoxide_kernel::unstable::entitlement::TenantEntitlements::default()
                .set_limit("kernel.api_rate_per_minute", level),
        ))
    }

    async fn reserve(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn confirm(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn release(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn record_usage(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }
}

/// Hạn mức của khách thay mức của máy chủ (ở đây máy chủ tắt): khách `a` 1 request/phút, khách `b` không giới hạn.
#[tokio::test]
async fn muc_theo_goi() {
    TestDatabase::run(async |test| {
        let plan = std::sync::Arc::new(Rate { limited: std::sync::Mutex::new(None) });
        let provider: std::sync::Arc<dyn autoxide_kernel::unstable::entitlement::Entitlements> =
            plan.clone();
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "owner-a", 1, &["kernel.settings.manage"])
            .user_in("b", "owner-b", 2, &["kernel.settings.manage"])
            .provide::<dyn autoxide_kernel::unstable::entitlement::Entitlements>(provider)
            .build()
            .await
            .unwrap();
        *plan.limited.lock().unwrap() = Some(app.tenant("a").await.unwrap().id());
        let get = |token: &'static str| app.get("/api/v1/kernel/settings").token(token).send();
        assert_eq!(get("owner-a").await.unwrap().status_code(), StatusCode::OK);
        assert_eq!(get("owner-a").await.unwrap().status_code(), StatusCode::TOO_MANY_REQUESTS);
        for _ in 0..5 {
            assert_eq!(get("owner-b").await.unwrap().status_code(), StatusCode::OK);
        }
    })
    .await
    .unwrap();
}
