//! Sandbox cách ly (bước 38): đối tác luôn là bộ giả
//! (không tới bộ nối thật, ghi hộp thư giả), mail chỉ tới nhân viên vào được sandbox, hộp thư giả
//! đọc được qua REST (tool MCP `kernel.list_sandbox_messages` gọi cùng hàm); khách thật không bị ảnh hưởng. Chạy với khách gốc ở database chung và
//! database riêng, trên cả SQLite và Postgres.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;
use std::time::Duration;

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::error::Error;
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_kernel::unstable::payment::{GatewayPaymentStatus, PaymentGateway, PaymentIntent};
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::sms::{SmsMessage, SmsPurpose, SmsSender};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakePaymentGateway, FakeSmsSender, TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::ExprTrait as _;
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery staple";

struct Fakes {
    sms: Arc<FakeSmsSender>,
    gateway: Arc<FakePaymentGateway>,
    voice: Arc<autoxide_testkit::FakeVoiceProvider>,
}

async fn app(test: &TestDatabase, dedicated: bool) -> (TestApp, Fakes) {
    let dir = std::env::temp_dir().join(format!("autoxide-sandbox-iso-{}", uuid::Uuid::now_v7()));
    let fakes = Fakes {
        sms: Arc::new(FakeSmsSender::new()),
        gateway: Arc::new(FakePaymentGateway::new()),
        voice: Arc::new(autoxide_testkit::FakeVoiceProvider::default()),
    };
    let builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string());
    let builder = if dedicated { builder.tenant_dedicated("shop") } else { builder.tenant("shop") };
    let app = builder
        .module(autoxide_mail::module())
        .module(autoxide_auth::module())
        .provide::<dyn SmsSender>(fakes.sms.clone())
        .contribute::<dyn PaymentGateway>(fakes.gateway.clone())
        .contribute::<dyn autoxide_kernel::unstable::voice::VoiceProvider>(fakes.voice.clone())
        .build()
        .await
        .unwrap();
    (app, fakes)
}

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

/// Chủ khách `shop` (role `admin`, email đã xác minh), đã đăng nhập; trả access token.
async fn owner(app: &TestApp, shop: &TenantContext) -> String {
    let email = "owner@shop.example";
    let account = NewAccount::new(email.to_owned(), "Owner".to_owned())
        .password(Some(PASSWORD.to_owned()))
        .admin(true);
    app.api::<dyn Accounts>().unwrap().create(shop, account).await.unwrap();
    let write = shop.database().write();
    let verified = sea_orm::sea_query::Query::update()
        .table(sea_orm::sea_query::Alias::new("auth_user"))
        .value(
            sea_orm::sea_query::Alias::new("email_verified_at"),
            sea_orm::Value::from(Timestamp::now()),
        )
        .and_where(sea_orm::sea_query::Expr::col(sea_orm::sea_query::Alias::new("email")).eq(email))
        .to_owned();
    write.execute(&verified).await.unwrap();
    let body = json!({"email": email, "password": PASSWORD});
    let (status, answer) = call(app, Method::POST, "/auth/login", "", "shop", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["data"]["access_token"].as_str().unwrap().to_owned()
}

async fn settle(app: &TestApp) {
    let worker = app.modules().worker(8).unwrap().blocked_delay(Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..5 {
        let ran = worker.run_once().await.unwrap();
        let delivered = dispatcher.run_once().await.unwrap();
        if ran == 0 && delivered == 0 {
            break;
        }
    }
}

fn sms(tenant: TenantId) -> SmsMessage {
    let to = PhoneNumber::parse("+84901234567", "84").unwrap();
    SmsMessage::new(tenant, to, "Your code is 123456", SmsPurpose::Otp, "otp-1")
}

async fn isolation(dedicated: bool) {
    TestDatabase::run(async |test| {
        let (app, fakes) = app(test, dedicated).await;
        let shop = app.tenant("shop").await.unwrap();
        let token = owner(&app, &shop).await;
        let path = format!("/kernel/tenants/{}/sandboxes", shop.id());
        let (status, created) =
            call(&app, Method::POST, &path, &token, "shop", Some(json!({"name": "Try"}))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        settle(&app).await;
        let sandbox =
            app.registry().tenant(TenantId::from_uuid(id.parse().unwrap())).await.unwrap();
        assert!(sandbox.is_sandbox());

        // doi_tac_trong_sandbox_luon_la_bo_gia: SMS không tới bộ nối, vào hộp thư giả.
        let sender = app.api::<dyn SmsSender>().unwrap();
        let receipt = sender.send(sms(sandbox.id())).await.unwrap();
        assert!(receipt.provider_reference.starts_with("SANDBOX-"), "{receipt:?}");
        assert!(fakes.sms.sent.lock().unwrap().is_empty(), "không gửi SMS thật");
        // Khách thật vẫn đi bộ nối.
        sender.send(sms(shop.id())).await.unwrap();
        assert_eq!(fakes.sms.sent.lock().unwrap().len(), 1);

        // Thanh toán: thành công giả, không tạo lượt thu ở cổng.
        let gateways = app.modules().contributions::<dyn PaymentGateway>();
        assert_eq!(gateways.len(), 1);
        let amount = Money::from_columns(250_000, "VND").unwrap();
        let expires = Timestamp::now() + autoxide_kernel::time::Duration::from_mins(15);
        let intent =
            PaymentIntent::new(uuid::Uuid::now_v7(), amount, "card", "Sandbox order", expires);
        let payment = gateways[0].create_payment(sandbox.id(), &intent).await.unwrap();
        assert!(payment.provider_ref.starts_with("SANDBOX-"));
        assert!(fakes.gateway.payments.lock().unwrap().is_empty(), "không gọi cổng thật");
        let state = gateways[0].payment_status(sandbox.id(), &payment.provider_ref).await.unwrap();
        assert_eq!(state, GatewayPaymentStatus::Succeeded { amount });
        gateways[0].create_payment(shop.id(), &intent).await.unwrap();
        assert_eq!(fakes.gateway.payments.lock().unwrap().len(), 1, "khách thật gọi cổng thật");

        // mail_sandbox_chi_toi_nhan_vien: chủ khách (vào được sandbox) nhận thật; người ngoài bị
        // giữ lại. Một mail tới người ngoài không chặn mail khác.
        let mailer = app.api::<dyn Mailer>().unwrap();
        let stranger = Mail::new("Buyer <buyer@example.com>", "Order shipped", "Hello");
        mailer.send(&sandbox, stranger).await.unwrap();
        let staff = Mail::new("owner@shop.example", "Sandbox ready", "Hello");
        mailer.send(&sandbox, staff).await.unwrap();

        // Hộp thư giả qua REST: ba thứ bị giữ, mới nhất trước; lọc theo kênh.
        let (status, held) =
            call(&app, Method::GET, "/kernel/sandbox/messages", &token, &id, None).await;
        assert_eq!(status, StatusCode::OK, "{held}");
        let items = held["data"].as_array().unwrap();
        let channels: Vec<&str> =
            items.iter().map(|item| item["channel"].as_str().unwrap()).collect();
        assert_eq!(channels, ["mail", "partner", "sms"], "{held}");
        assert_eq!(items[0]["reason"], "recipient_not_allowed");
        assert_eq!(items[0]["recipient"], "Buyer <buyer@example.com>");
        assert_eq!(items[1]["provider"], "fake");
        assert_eq!(items[1]["subject"], "payment.create");
        assert_eq!(items[1]["body"]["amount"]["minor"], 250_000);
        assert_eq!(items[2]["recipient"], "+84901234567");
        let (_, only) =
            call(&app, Method::GET, "/kernel/sandbox/messages?channel=sms", &token, &id, None)
                .await;
        assert_eq!(only["data"].as_array().unwrap().len(), 1);
        // Ở khách thật: chỉ có nghĩa trong sandbox.
        let (status, refused) =
            call(&app, Method::GET, "/kernel/sandbox/messages", &token, "shop", None).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::CONFLICT, Some("tenancy.sandbox_only"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sandbox_cach_ly_database_chung() {
    isolation(false).await;
}

#[tokio::test]
async fn sandbox_cach_ly_database_rieng() {
    isolation(true).await;
}

/// Gói giả: bật mọi module, khách nào cũng giữ được tối đa [`SANDBOX_LIMIT`] sandbox cùng lúc; mọi suất
/// khác giữ được ngay (`reserve` luôn được).
struct TwoSandboxes;

const SANDBOX_LIMIT: i64 = 2;

#[async_trait::async_trait]
impl Entitlements for TwoSandboxes {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan =
            TenantEntitlements::default().set_limit("kernel.sandboxes", Some(SANDBOX_LIMIT));
        for module in crate::modules::all() {
            plan = plan.enable_module(module.manifest().name());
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

/// Số sandbox một khách giữ cùng lúc theo hạn mức `kernel.sandboxes` của gói khách gốc (khi có bên cung cấp
/// quyền dùng); quá hạn mức → `limit_exceeded`. Mọi module thật.
#[tokio::test]
async fn sandbox_theo_han_muc_cua_goi_khach_goc() {
    TestDatabase::run(async |test| {
        let dir =
            std::env::temp_dir().join(format!("autoxide-sandbox-all-{}", uuid::Uuid::now_v7()));
        let plan: Arc<dyn Entitlements> = Arc::new(TwoSandboxes);
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
            .tenant("shop")
            .user_in("shop", "owner", 2, &["kernel.sandboxes.manage", "kernel.sandboxes.read"])
            .provide::<dyn Entitlements>(plan);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let shop = app.tenant("shop").await.unwrap();

        let path = format!("/api/v1/kernel/tenants/{}/sandboxes", shop.id());
        for n in 0..SANDBOX_LIMIT {
            let body = json!({"name": format!("Try {n}")});
            let created = app.post(&path).token("owner").json(body).send().await.unwrap();
            assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.text());
        }
        settle(&app).await;
        let refused =
            app.post(&path).token("owner").json(json!({"name": "One more"})).send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(refused.json()["code"], "limit_exceeded", "{}", refused.text());
    })
    .await
    .unwrap();
}

/// Gọi điện (bước 61): sandbox không gọi nhà cung cấp thoại thật; khách thật vẫn gọi.
#[tokio::test]
async fn thoai_trong_sandbox_la_gia() {
    use autoxide_kernel::unstable::voice::{OutboundCall, VoiceProvider};
    TestDatabase::run(async |test| {
        let (app, fakes) = app(test, false).await;
        let shop = app.tenant("shop").await.unwrap();
        let token = owner(&app, &shop).await;
        let path = format!("/kernel/tenants/{}/sandboxes", shop.id());
        let (status, created) =
            call(&app, Method::POST, &path, &token, "shop", Some(json!({"name": "Try"}))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        settle(&app).await;
        let sandbox =
            app.registry().tenant(TenantId::from_uuid(id.parse().unwrap())).await.unwrap();
        let providers = app.modules().contributions::<dyn VoiceProvider>();
        assert_eq!(providers.len(), 1);
        let outbound = OutboundCall::new(
            uuid::Uuid::now_v7(),
            PhoneNumber::parse("02838221234", "84").unwrap(),
            PhoneNumber::parse("+84901234567", "84").unwrap(),
            "agent",
        );
        let placed = providers[0].place_call(sandbox.id(), &outbound).await.unwrap();
        assert!(placed.provider_call_id.starts_with("SANDBOX-"), "{placed:?}");
        assert!(fakes.voice.calls().is_empty(), "không gọi nhà cung cấp thật");
        let (_, held) =
            call(&app, Method::GET, "/kernel/sandbox/messages", &token, &id, None).await;
        let text = held.to_string();
        assert!(text.contains("voice.call") && !text.contains("901234567"), "{text}");
        providers[0].place_call(shop.id(), &outbound).await.unwrap();
        assert_eq!(fakes.voice.calls().len(), 1, "khách thật gọi nhà cung cấp thật");
    })
    .await
    .unwrap();
}
