//! Webhook từ sandbox thật: khách thật và sandbox (tạo qua REST, `kernel_tenants.sandbox_of`) đều có
//! endpoint; event đi đúng đường outbox → dispatcher → job gửi → máy nhận. Thân nhận được của sandbox có
//! `"sandbox": true` (và header `Autoxide-Sandbox`), của khách thật `false`; cả hai ký đúng bằng secret của
//! chính endpoint. Sandbox chưa cho URL thì thân vào hộp thư giả, máy nhận không thấy gì. Chạy trên cả SQLite
//! và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeProviderServer, ProviderRequest, TestApp, TestDatabase};
use base64::Engine as _;
use hmac::{Hmac, Mac as _};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::ExprTrait as _;
use serde_json::{Value, json};
use sha2::Sha256;
use std::time::Duration;

const PASSWORD: &str = "correct horse battery staple";
const EMAIL: &str = "owner@shop.example";
/// Event mà cả hai endpoint nhận: chính việc tạo endpoint (phát sau khi endpoint đã có).
const EVENT: &str = "webhooks.endpoint_created";

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-sandbox-hook-{}", uuid::Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        // Máy nhận chạy trên 127.0.0.1, giao thức http.
        .setting("AUTOXIDE_WEBHOOKS_ALLOW_HTTP", "true")
        .setting("AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS", "true")
        .tenant("shop")
        .module(autoxide_mail::module())
        .module(autoxide_auth::module())
        .module(autoxide_webhooks::module())
        .build()
        .await
        .unwrap()
}

/// Một request tới `/api/v1…` ở khách `tenant` (slug hay ID sandbox); trả (status, thân).
async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    token: &str,
    tenant: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request =
        app.request(method, &format!("/api/v1{path}")).header("autoxide-tenant", tenant);
    if !token.is_empty() {
        request = request.token(token);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    let body = if response.body().is_empty() { Value::Null } else { response.json() };
    (status, body)
}

/// Chủ khách `shop` (admin, email đã xác minh), đã đăng nhập; trả access token.
async fn owner(app: &TestApp, shop: &TenantContext) -> String {
    let account = NewAccount::new(EMAIL.to_owned(), "Owner".to_owned())
        .password(Some(PASSWORD.to_owned()))
        .admin(true);
    app.api::<dyn Accounts>().unwrap().create(shop, account).await.unwrap();
    // Đăng nhập (bật TOTP bằng mật khẩu) TRƯỚC khi đánh dấu email đã xác minh: admin chưa có MFA mà email đã xác minh
    // thì yếu tố đầu tiên phải chứng minh hộp thư bằng token qua mail.
    let token = super::usable::kit::admin_login_in(app, "shop", EMAIL, PASSWORD).await;
    let verified = sea_orm::sea_query::Query::update()
        .table(sea_orm::sea_query::Alias::new("auth_user"))
        .value(
            sea_orm::sea_query::Alias::new("email_verified_at"),
            sea_orm::Value::from(Timestamp::now()),
        )
        .and_where(sea_orm::sea_query::Expr::col(sea_orm::sea_query::Alias::new("email")).eq(EMAIL))
        .to_owned();
    shop.database().write().execute(&verified).await.unwrap();
    token
}

/// Chạy job và dispatcher tới khi hết việc (event → lần giao → job gửi → máy nhận).
async fn settle(app: &TestApp) {
    let worker = app.modules().worker(8).unwrap().blocked_delay(Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..8 {
        let ran = worker.run_once().await.unwrap();
        let delivered = dispatcher.run_once().await.unwrap();
        if ran == 0 && delivered == 0 {
            break;
        }
    }
}

/// Tạo endpoint nhận `EVENT` ở khách `tenant` trỏ tới `url`; trả secret ký (chỉ hiện một lần).
async fn endpoint(app: &TestApp, token: &str, tenant: &str, url: &str) -> String {
    let body = json!({"url": url, "events": [EVENT]});
    let (status, created) = call(app, Method::POST, "/webhooks", token, tenant, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["secret"].as_str().unwrap().to_owned()
}

/// Chữ ký Standard Webhooks của `request` tính lại bằng `secret` (độc lập với code của module).
fn signature(secret: &str, request: &ProviderRequest, body: &str) -> String {
    let engine = base64::engine::general_purpose::STANDARD;
    let key = engine.decode(secret.strip_prefix("whsec_").unwrap()).unwrap();
    let id = request.header("webhook-id").unwrap();
    let timestamp = request.header("webhook-timestamp").unwrap();
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&key).unwrap();
    mac.update(format!("{id}.{timestamp}.{body}").as_bytes());
    format!("v1,{}", engine.encode(mac.finalize().into_bytes()))
}

#[tokio::test]
async fn webhook_tu_sandbox_that_mang_co_sandbox_va_chu_ky_dung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let shop = app.tenant("shop").await.unwrap();
        let token = owner(&app, &shop).await;
        let receiver = FakeProviderServer::start().await.unwrap();
        for path in ["/real", "/test", "/held"] {
            receiver.reply("POST", path, 200, json!({}));
        }

        // Sandbox tạo qua REST (job sao chép chạy xong); chủ khách vào bằng uỷ quyền.
        let path = format!("/kernel/tenants/{}/sandboxes", shop.id());
        let (status, created) =
            call(&app, Method::POST, &path, &token, "shop", Some(json!({"name": "Try"}))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        settle(&app).await;
        let sandbox = app
            .registry()
            .tenant(autoxide_kernel::tenancy::TenantId::from_uuid(id.parse().unwrap()))
            .await
            .unwrap();
        assert!(sandbox.is_sandbox());
        assert_eq!(sandbox.sandbox_of(), Some(shop.id()));

        // Chỉ URL có tiền tố này được gửi thật từ sandbox; `/held` thì không.
        let prefix = format!("{}/test", receiver.url());
        let (status, set) = call(
            &app,
            Method::PUT,
            "/kernel/settings/kernel.sandbox.webhook_urls",
            &token,
            &id,
            Some(json!({"value": prefix})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{set}");

        let real = endpoint(&app, &token, "shop", &format!("{}/real", receiver.url())).await;
        let test_secret = endpoint(&app, &token, &id, &format!("{}/test", receiver.url())).await;
        endpoint(&app, &token, &id, &format!("{}/held", receiver.url())).await;
        settle(&app).await;

        let requests = receiver.take_requests();
        let on = |path: &str| -> Vec<&ProviderRequest> {
            requests.iter().filter(|request| request.path == path).collect()
        };

        // Khách thật: `sandbox` false, không header, chữ ký đúng.
        let [shop_request] = on("/real")[..] else { panic!("khách thật: {requests:?}") };
        let body = String::from_utf8(shop_request.body.to_vec()).unwrap();
        let parsed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!((parsed["type"].as_str(), &parsed["sandbox"]), (Some(EVENT), &json!(false)));
        assert!(shop_request.header("autoxide-sandbox").is_none());
        assert_eq!(
            shop_request.header("webhook-signature"),
            Some(&*signature(&real, shop_request, &body))
        );

        // Sandbox: `sandbox` true trong thân đã ký, kèm header; chữ ký đúng với secret của endpoint sandbox.
        // Endpoint `/test` nhận event tạo chính nó và event tạo `/held` (cùng khách, cùng event kind).
        let from_sandbox = on("/test");
        assert!(!from_sandbox.is_empty(), "{requests:?}");
        for request in from_sandbox {
            let body = String::from_utf8(request.body.to_vec()).unwrap();
            let parsed: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(parsed["sandbox"], json!(true), "{parsed}");
            assert_eq!(request.header("autoxide-sandbox"), Some("true"));
            let expected = signature(&test_secret, request, &body);
            assert_eq!(request.header("webhook-signature"), Some(&*expected));
            // Chữ ký của khách thật không dùng được cho thân sandbox.
            assert_ne!(
                request.header("webhook-signature"),
                Some(&*signature(&real, request, &body))
            );
        }

        // URL ngoài danh sách cho phép: máy nhận không thấy gì, thân nằm trong hộp thư giả của sandbox.
        assert!(on("/held").is_empty(), "{requests:?}");
        let (status, held) =
            call(&app, Method::GET, "/kernel/sandbox/messages?channel=webhook", &token, &id, None)
                .await;
        assert_eq!(status, StatusCode::OK, "{held}");
        let held = held["data"].as_array().unwrap();
        assert!(!held.is_empty(), "{held:?}");
        assert!(held.iter().all(|message| message["reason"] == "url_not_allowed"), "{held:?}");
    })
    .await
    .unwrap();
}
