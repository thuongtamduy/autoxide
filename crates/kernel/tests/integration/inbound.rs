//! Webhook nhà cung cấp của khách gửi tới một module (`autoxide_kernel::inbound`): kiểm chữ ký bằng secret của đúng khách,
//! nhận một lần dù gửi lại hay gửi chồng nhau, trần cỡ thân và tần suất, gói và khách chỉ đọc, câu trả lời do module chọn.
//! Lượt tách / gộp: `inbound_relocation.rs`. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{
    InboundAnswer, InboundCheck, InboundReceiver, InboundRequest, InboundWebhook, InboundWebhooks,
};
use autoxide_kernel::migration::{Migration, Plan, Table, schema};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::secret::{constant_time_eq, hex, hmac_sha256};
use autoxide_kernel::tenancy::{Relocation, TenantContext, TenantId};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakePlans, TestApp, TestDatabase, TestResponse};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) const PARTNER: InboundWebhook = InboundWebhook::new(
    "pay.connection.partner",
    "/api/v1/pay/hooks/partner",
    "Paste into Partner > Webhooks.",
)
.max_bytes(2048)
.per_minute(40)
.also_get();

/// Chạy cả khi khách chỉ đọc; tự chọn câu trả lời khi bị từ chối.
const REFUSALS: InboundWebhook =
    InboundWebhook::new("pay.connection.refusals", "/api/v1/pay/hooks/refusals", "Paste.")
        .allowed_while_read_only()
        .per_minute(3);

struct Tables;

impl Migration for Tables {
    fn name(&self) -> &'static str {
        "m0001_create_pay"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("pay_orders")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid_null("org_id"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_table(
            Table::new("pay_notices")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("order_id"))
                .column(schema::text("event"))
                .primary_key(["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("pay_notices");
        plan.drop_table("pay_orders");
    }
}

/// Một lần module bị hỏi: hàm nào, khách nào, địa chỉ do khách nào cấp.
pub(crate) type Asked = (&'static str, TenantId, TenantId);

/// Module mẫu: secret của từng khách nằm trong một bảng của test (cài đặt của khách không đi theo lượt tách / gộp).
#[derive(Clone, Default)]
pub(crate) struct Pay {
    pub(crate) secrets: Arc<Mutex<HashMap<TenantId, String>>>,
    /// Số lần `receive` kế tiếp sẽ hỏng SAU khi đã ghi dòng.
    pub(crate) failures: Arc<AtomicU32>,
    /// Từng lần bị hỏi, theo thứ tự.
    pub(crate) seen: Arc<Mutex<Vec<Asked>>>,
}

impl Pay {
    pub(crate) fn sign_for(&self, tenant: TenantId, secret: &str) {
        self.secrets.lock().unwrap().insert(tenant, secret.to_owned());
    }
}

impl Module for Pay {
    fn manifest(&self) -> Manifest {
        Manifest::new("pay", "Payments.").migrations(|| vec![Box::new(Tables)]).relocation(
            Relocation::new().by_org(&["pay_orders"]).follow(
                "pay_notices",
                "order_id",
                "pay_orders",
            ),
        )
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.inbound_webhook(PARTNER, Arc::new(self.clone()))?;
        context.inbound_webhook(REFUSALS, Arc::new(OwnRefusal(self.clone())))
    }
}

#[autoxide_kernel::async_trait]
impl InboundReceiver for Pay {
    async fn check(
        &self,
        tenant: &TenantContext,
        request: &InboundRequest,
    ) -> Result<InboundCheck, Error> {
        self.seen.lock().unwrap().push(("check", tenant.id(), request.issued_by()));
        let secret = self.secrets.lock().unwrap().get(&tenant.id()).cloned();
        let Some(secret) = secret else { return Ok(InboundCheck::Refused) };
        let signed = match request.method() {
            "GET" => request.query().split("&sig=").next().unwrap_or_default().as_bytes(),
            _ => request.body(),
        };
        let pairs = request.query_pairs();
        let given = pairs.iter().find(|(name, _)| name == "sig").map(|(_, value)| value.as_str());
        let given = given.or_else(|| request.headers().get("x-signature")).unwrap_or_default();
        let wanted = hex(&hmac_sha256(secret.as_bytes(), signed));
        if !constant_time_eq(wanted.as_bytes(), given.as_bytes()) {
            return Ok(InboundCheck::Refused);
        }
        if let Some((_, challenge)) = pairs.iter().find(|(name, _)| name == "challenge") {
            return Ok(InboundCheck::Answer(InboundAnswer::text(200, "text/plain", challenge)));
        }
        let body: Value = request.json()?;
        let order: Uuid = body["order"].as_str().unwrap().parse().unwrap();
        // Đơn không ở khách này (đã đi theo lượt tách): không phải của khách này.
        let read = tenant.db().read_latest();
        let found: Vec<(Uuid,)> = read
            .sql("SELECT id FROM pay_orders WHERE tenant_id = :tenant AND id = :id")
            .bind("id", order)
            .all()
            .await?;
        if found.is_empty() {
            return Ok(InboundCheck::Refused);
        }
        Ok(InboundCheck::Delivery(body["id"].as_str().unwrap().to_owned()))
    }

    async fn receive(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        request: &InboundRequest,
    ) -> Result<InboundAnswer, Error> {
        self.seen.lock().unwrap().push(("receive", tenant.id(), request.issued_by()));
        let body: Value = request.json()?;
        let row = Uuid::now_v7();
        let order: Uuid = body["order"].as_str().unwrap().parse().unwrap();
        transaction
            .sql(
                "INSERT INTO pay_notices (tenant_id, id, order_id, event) VALUES (:tenant, :id, :o, :e)",
            )
            .bind("id", row)
            .bind("o", order)
            .bind("e", body["id"].as_str().unwrap().to_owned())
            .execute()
            .await?;
        if self
            .failures
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(Error::unavailable("pay.busy", "Busy."));
        }
        // Câu trả lời khác nhau mỗi lần nhận: gửi lại phải được đúng câu của lần đầu.
        Ok(InboundAnswer::json(201, json!({"success": true, "row": row}).to_string()))
    }
}

struct OwnRefusal(Pay);

#[autoxide_kernel::async_trait]
impl InboundReceiver for OwnRefusal {
    async fn check(
        &self,
        tenant: &TenantContext,
        request: &InboundRequest,
    ) -> Result<InboundCheck, Error> {
        self.0.check(tenant, request).await
    }

    async fn receive(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        request: &InboundRequest,
    ) -> Result<InboundAnswer, Error> {
        self.0.receive(tenant, transaction, request).await
    }

    fn refusal(&self) -> Option<InboundAnswer> {
        Some(InboundAnswer::json(200, r#"{"RspCode":"97"}"#))
    }
}

pub(crate) async fn path_of(
    app: &TestApp,
    tenant: &TenantContext,
    hook: &InboundWebhook,
) -> String {
    app.api::<InboundWebhooks>().unwrap().path(tenant, hook).await.unwrap()
}

pub(crate) async fn order(tenant: &TenantContext, org: Option<Uuid>) -> Uuid {
    let id = Uuid::now_v7();
    let write = tenant.db().begin_write().await.unwrap();
    write
        .sql("INSERT INTO pay_orders (tenant_id, id, org_id) VALUES (:tenant, :id, :org)")
        .bind("id", id)
        .bind("org", org)
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
    id
}

pub(crate) async fn events(tenant: &TenantContext) -> Vec<String> {
    let rows: Vec<(String,)> = tenant
        .db()
        .read_latest()
        .sql("SELECT event FROM pay_notices WHERE tenant_id = :tenant ORDER BY id")
        .all()
        .await
        .unwrap();
    rows.into_iter().map(|(event,)| event).collect()
}

/// Gửi thông báo `id` về đơn `order`, ký bằng `secret`.
pub(crate) async fn notify(
    app: &TestApp,
    path: &str,
    secret: &str,
    id: &str,
    order: Uuid,
) -> TestResponse {
    let body = json!({"id": id, "order": order}).to_string();
    let signature = hex(&hmac_sha256(secret.as_bytes(), body.as_bytes()));
    let request =
        app.post(path).header("x-signature", &signature).header("x-client-ip", "203.0.113.7");
    request.bytes(body).send().await.unwrap()
}

pub(crate) fn code(answer: &TestResponse) -> (u16, String) {
    let code = answer.json()["code"].as_str().unwrap_or_default().to_owned();
    (answer.status_code().as_u16(), code)
}

async fn app(test: &TestDatabase, pay: &Pay, plans: &FakePlans) -> TestApp {
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "x-client-ip")
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
        .setting("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123")
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .module(pay.clone())
        .tenant("a")
        .tenant("b")
        .plans(plans)
        .user_in("a", "admin", 1, &["kernel.settings.manage"])
        .build()
        .await
        .unwrap();
    for slug in ["a", "b"] {
        pay.sign_for(app.tenant(slug).await.unwrap().id(), &format!("secret-of-{slug}"));
    }
    app
}

#[tokio::test]
async fn nhan_mot_lan_va_tra_dung_cau_cua_lan_dau() {
    TestDatabase::run(async |test| {
        let pay = Pay::default();
        let app = app(test, &pay, &FakePlans::default()).await;
        let a = app.tenant("a").await.unwrap();
        let path = path_of(&app, &a, &PARTNER).await;
        let order = order(&a, None).await;

        let first = notify(&app, &path, "secret-of-a", "e-1", order).await;
        assert_eq!(first.status_code(), StatusCode::CREATED, "{}", first.text());
        assert_eq!(first.header("content-type"), "application/json");
        assert_eq!(first.json()["success"], true);
        assert_eq!(first.header("cache-control"), "no-store");
        // Gửi lại: cùng câu trả lời, không nhận lần hai. ID khác: nhận.
        let again = notify(&app, &path, "secret-of-a", "e-1", order).await;
        assert_eq!((again.status_code(), again.text()), (first.status_code(), first.text()));
        notify(&app, &path, "secret-of-a", "e-2", order).await;
        assert_eq!(events(&a).await, ["e-1", "e-2"]);

        // Tám lần gửi chồng nhau của một thông báo: một lần nhận, tám câu trả lời giống nhau.
        let sent = (0..8).map(|_| notify(&app, &path, "secret-of-a", "e-3", order));
        let answers = futures_util::future::join_all(sent).await;
        for answer in &answers {
            assert_eq!(
                (answer.status_code(), answer.text()),
                (StatusCode::CREATED, answers[0].text())
            );
        }
        assert_eq!(events(&a).await.iter().filter(|event| *event == "e-3").count(), 1);

        // Nhận hỏng giữa chừng: không gì được ghi, kể cả dấu đã nhận; gửi lại thì nhận.
        pay.failures.store(1, Ordering::SeqCst);
        let failed = notify(&app, &path, "secret-of-a", "e-4", order).await;
        assert_eq!(code(&failed), (503, "pay.busy".to_owned()));
        assert_eq!(events(&a).await.len(), 3);
        let retried = notify(&app, &path, "secret-of-a", "e-4", order).await;
        assert_eq!(retried.status_code(), StatusCode::CREATED);
        assert_eq!(events(&a).await.len(), 4);
    })
    .await
    .unwrap();
}

/// Địa chỉ chỉ dẫn đường, chữ ký mới là bằng chứng: secret của khách khác, địa chỉ của webhook khác, token bịa đều không
/// ghi gì vào khách nào.
#[tokio::test]
async fn khong_nhan_thay_khach_khac() {
    TestDatabase::run(async |test| {
        let pay = Pay::default();
        let app = app(test, &pay, &FakePlans::default()).await;
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let (to_a, to_b) = (path_of(&app, &a, &PARTNER).await, path_of(&app, &b, &PARTNER).await);
        assert_ne!(to_a, to_b);
        let (of_a, of_b) = (order(&a, None).await, order(&b, None).await);

        let refused = (401, "inbound.refused".to_owned());
        assert_eq!(code(&notify(&app, &to_a, "secret-of-b", "x", of_a).await), refused);
        assert_eq!(code(&notify(&app, &to_a, "secret-of-b", "x", of_b).await), refused);
        assert_eq!(code(&notify(&app, &to_b, "secret-of-a", "x", of_a).await), refused);
        // Đúng chữ ký của B, gửi về địa chỉ của A: A từ chối, và B không được hỏi tới.
        assert!(events(&a).await.is_empty() && events(&b).await.is_empty());

        // Phần thô của A ghép với ID của B, token của webhook khác, token bịa: không có địa chỉ đó.
        let unknown = (404, "inbound.webhook_unknown".to_owned());
        let raw = to_a.rsplit('.').next().unwrap();
        let prefix = to_b.rsplit_once('.').unwrap().0;
        let other_hook = path_of(&app, &a, &REFUSALS).await;
        let moved = format!("{}/{}", PARTNER.path(), other_hook.rsplit('/').next().unwrap());
        let nobody = format!("{}/t{}.{raw}", PARTNER.path(), Uuid::now_v7().simple());
        for wrong in [format!("{prefix}.{raw}"), moved, nobody, format!("{}/nope", PARTNER.path())]
        {
            assert_eq!(
                code(&notify(&app, &wrong, "secret-of-a", "x", of_a).await),
                unknown,
                "{wrong}"
            );
        }
        // Người gọi nêu khách bằng header hay đăng nhập không đổi được khách của địa chỉ.
        let body = json!({"id": "h", "order": of_a}).to_string();
        let signature = hex(&hmac_sha256(b"secret-of-a", body.as_bytes()));
        let sent = app.post(&to_a).header("autoxide-tenant", "b").header("x-signature", &signature);
        assert_eq!(sent.bytes(body).send().await.unwrap().status_code(), StatusCode::CREATED);
        assert_eq!((events(&a).await.len(), events(&b).await.len()), (1, 0));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tran_co_than_tan_suat_va_bat_tay() {
    TestDatabase::run(async |test| {
        let pay = Pay::default();
        let app = app(test, &pay, &FakePlans::default()).await;
        let a = app.tenant("a").await.unwrap();
        let path = path_of(&app, &a, &PARTNER).await;
        let big = app.post(&path).bytes(vec![b'x'; 2049]).send().await.unwrap();
        assert_eq!(code(&big), (413, "payload_too_large".to_owned()));
        // Không khai `Content-Length`: đếm trong lúc đọc.
        let chunks = (0..5).map(|_| vec![b'x'; 512]);
        let streamed = app.post(&path).chunks(chunks).send().await.unwrap();
        assert_eq!(code(&streamed), (413, "payload_too_large".to_owned()));

        // Bắt tay bằng GET: trả đúng chữ nhà cung cấp gửi, không ghi gì.
        let query = "challenge=c%20h&x=1";
        let signature = hex(&hmac_sha256(b"secret-of-a", query.as_bytes()));
        let shaken = app.get(&format!("{path}?{query}&sig={signature}")).send().await.unwrap();
        assert_eq!((shaken.status_code(), shaken.text().as_str()), (StatusCode::OK, "c h"));
        assert_eq!(shaken.header("content-type"), "text/plain");
        let unsigned = app.get(&format!("{path}?{query}")).send().await.unwrap();
        assert_eq!(code(&unsigned), (401, "inbound.refused".to_owned()));
        // Webhook không khai `also_get` thì chỉ nhận POST.
        let other = path_of(&app, &a, &REFUSALS).await;
        let get = app.get(&other).unchecked().send().await.unwrap();
        assert_eq!(get.status_code().as_u16(), 405);

        // Trần tần suất tính theo địa chỉ gọi và theo webhook: địa chỉ khác và webhook khác không bị vạ lây.
        let send = async |ip: &str, hook: &str| {
            app.post(hook).header("x-client-ip", ip).bytes("{}").send().await.unwrap()
        };
        for _ in 0..3 {
            let refused = send("198.51.100.1", &other).await;
            // Module tự chọn câu từ chối.
            assert_eq!(
                (refused.status_code(), refused.text().as_str()),
                (StatusCode::OK, r#"{"RspCode":"97"}"#)
            );
        }
        let limited = send("198.51.100.1", &other).await;
        assert_eq!(code(&limited), (429, "inbound.rate_limited".to_owned()));
        assert!(limited.header("retry-after").parse::<u64>().unwrap() >= 1);
        assert_eq!(send("198.51.100.2", &other).await.status_code(), StatusCode::OK);
        assert_eq!(code(&send("198.51.100.1", &path).await).0, 401);
        test.clock().advance(Duration::from_secs(61));
        assert_eq!(send("198.51.100.1", &other).await.status_code(), StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn goi_khong_co_module_va_khach_chi_doc() {
    TestDatabase::run(async |test| {
        let (pay, plans) = (Pay::default(), FakePlans::default());
        let app = app(test, &pay, &plans).await;
        let a = app.tenant("a").await.unwrap();
        let (path, lawful) =
            (path_of(&app, &a, &PARTNER).await, path_of(&app, &a, &REFUSALS).await);
        let order = order(&a, None).await;
        let listed = async || {
            let answer =
                app.get("/api/v1/kernel/connections/webhooks").token("admin").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            answer.json()["data"].as_array().unwrap().clone()
        };
        let shown = listed().await;
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0]["connection"], "pay.connection.partner");
        assert_eq!(shown[0]["path"], path);
        assert_eq!(shown[0]["url"], format!("https://api.example.com{path}"));

        plans.set_read_only(a.id(), true);
        let refused = notify(&app, &path, "secret-of-a", "r", order).await;
        assert_eq!(code(&refused), (403, "tenant_read_only".to_owned()));
        // Người không ký đúng không biết được khách đang chỉ đọc.
        assert_eq!(code(&notify(&app, &path, "wrong", "r", order).await).0, 401);
        assert_eq!(
            notify(&app, &lawful, "secret-of-a", "r", order).await.status_code(),
            StatusCode::CREATED
        );
        plans.set_read_only(a.id(), false);
        assert_eq!(
            notify(&app, &path, "secret-of-a", "r", order).await.status_code(),
            StatusCode::CREATED
        );

        plans.set_modules(a.id(), &["shop"]);
        let refused = notify(&app, &path, "secret-of-a", "p", order).await;
        assert_eq!(code(&refused), (403, "module_not_enabled".to_owned()));
        assert!(listed().await.is_empty());
        plans.set_modules(a.id(), &["pay"]);
        assert_eq!(
            notify(&app, &path, "secret-of-a", "p", order).await.status_code(),
            StatusCode::CREATED
        );
        assert_eq!(events(&a).await.len(), 3);
    })
    .await
    .unwrap();
}

/// Dấu đã nhận sống đủ hạn nhớ rồi được dọn; tài liệu API của webhook đủ và đúng khuôn.
#[tokio::test]
async fn don_dau_cu_va_tai_lieu() {
    TestDatabase::run(async |test| {
        let pay = Pay::default();
        let app = app(test, &pay, &FakePlans::default()).await;
        let a = app.tenant("a").await.unwrap();
        let path = path_of(&app, &a, &PARTNER).await;
        let order = order(&a, None).await;
        notify(&app, &path, "secret-of-a", "old", order).await;
        // Một ngày trước hạn: còn nhớ, dù lượt dọn đã chạy.
        for (days, received) in [(29, 1), (2, 2)] {
            test.clock().advance(Duration::from_hours(24 * days));
            app.modules().worker(1).unwrap().run_once().await.unwrap();
            notify(&app, &path, "secret-of-a", "old", order).await;
            assert_eq!(events(&a).await.len(), received, "{days}");
        }

        let problems = autoxide_kernel::unstable::http::lint(app.openapi());
        assert_eq!(problems, Vec::<String>::new());
        let document = serde_json::to_value(app.openapi()).unwrap();
        let documented = &document["paths"]["/api/v1/pay/hooks/partner/{token}"];
        assert_eq!(documented["post"]["operationId"], "pay_receive_hooks_partner");
        assert_eq!(documented["get"]["operationId"], "pay_receive_get_hooks_partner");
        assert_eq!(documented["post"]["x-public"], true);
        assert!(document["paths"]["/api/v1/pay/hooks/refusals/{token}"]["get"].is_null());
    })
    .await
    .unwrap();
}

/// Khai sai thì máy chủ không khởi động, và nói rõ vì sao.
#[tokio::test]
async fn khai_sai_thi_khong_khoi_dong() {
    struct Wrong(&'static [InboundWebhook]);

    impl Module for Wrong {
        fn manifest(&self) -> Manifest {
            Manifest::new("wrong", "")
        }

        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            for hook in self.0 {
                context.inbound_webhook(*hook, Arc::new(Pay::default()))?;
            }
            Ok(())
        }
    }

    const fn at(path: &'static str) -> InboundWebhook {
        InboundWebhook::new("wrong.connection.x", path, "Paste.")
    }
    const fn of(connection: &'static str, description: &'static str) -> InboundWebhook {
        InboundWebhook::new(connection, "/api/v1/wrong/x", description)
    }
    const CASES: [(&[InboundWebhook], &str); 11] = [
        (&[at("/api/v1/pay/hooks/x")], "`/api/v1/wrong/<name>`"),
        (&[at("/api/v1/wrong")], "`/api/v1/wrong/<name>`"),
        (&[at("/api/v1/wrong/{id}")], "`/api/v1/wrong/<name>`"),
        (&[at("/api/v1/wrong/x/")], "`/api/v1/wrong/<name>`"),
        (&[at("/api/v1/wrong/x"), at("/api/v1/wrong/x")], "declared twice"),
        (&[at("/api/v1/wrong/x").per_minute(0)], "limit of zero"),
        (&[at("/api/v1/wrong/a-b"), at("/api/v1/wrong/a/b")], "differs only by"),
        (&[of("anything", "Paste.")], "`wrong.connection.<kind>`"),
        (&[of("other.connection.x", "Paste.")], "`wrong.connection.<kind>`"),
        (&[of("wrong.connection.", "Paste.")], "`wrong.connection.<kind>`"),
        (&[of("wrong.connection.x", " ")], "where to paste"),
    ];
    TestDatabase::run(async |test| {
        for (hooks, reason) in CASES {
            let error = TestApp::builder(test).module(Wrong(hooks)).build().await.err().unwrap();
            assert!(error.to_string().contains(reason), "{reason}: {error}");
        }
    })
    .await
    .unwrap();
}
