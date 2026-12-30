//! Webhook nhận vào khi mọi thứ không suôn sẻ: hai khách cùng secret, khách bị chặn, bên nhận hỏng hay trả lời
//! lạ, header lạ, trần tần suất chung, log. Module thử `mart` nhận đơn MỚI của một sàn: chỉ có chữ ký, không có bản ghi nào để
//! tra trước. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{
    InboundAnswer, InboundCheck, InboundReceiver, InboundRequest, InboundWebhook,
};
use autoxide_kernel::migration::{Migration, Plan, Table, schema};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::secret::{constant_time_eq, hex, hmac_sha256};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase, TestResponse};
use sea_orm::TransactionTrait as _;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::inbound::{code, path_of};

const SALES: InboundWebhook =
    InboundWebhook::new("mart.connection.sale", "/api/v1/mart/hooks/sales", "Paste.").also_get();
/// Tự chọn câu từ chối (2xx).
const POLITE: InboundWebhook =
    InboundWebhook::new("mart.connection.sale", "/api/v1/mart/hooks/polite", "Paste.")
        .per_minute(2);

struct Tables;

impl Migration for Tables {
    fn name(&self) -> &'static str {
        "m0001_create_mart"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("mart_orders")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid_null("org_id"))
                .column(schema::text("event"))
                .primary_key(["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("mart_orders");
    }
}

#[derive(Clone, Default)]
struct Mart(Arc<Mutex<HashMap<TenantId, String>>>);

impl Mart {
    fn sign_for(&self, tenant: &TenantContext, secret: &str) {
        self.0.lock().unwrap().insert(tenant.id(), secret.to_owned());
    }
}

impl Module for Mart {
    fn manifest(&self) -> Manifest {
        Manifest::new("mart", "Orders of marketplaces.").migrations(|| vec![Box::new(Tables)])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.inbound_webhook(SALES, Arc::new(self.clone()))?;
        context.inbound_webhook(POLITE, Arc::new(Polite(self.clone())))
    }
}

#[autoxide_kernel::async_trait]
impl InboundReceiver for Mart {
    async fn check(
        &self,
        tenant: &TenantContext,
        request: &InboundRequest,
    ) -> Result<InboundCheck, Error> {
        let secret = self.0.lock().unwrap().get(&tenant.id()).cloned();
        // Như `ProviderAccounts::require` khi khách chưa đặt tài khoản.
        let secret =
            secret.ok_or_else(|| Error::bad_request("provider.not_configured", "Unset."))?;
        let wanted = hex(&hmac_sha256(secret.as_bytes(), request.body()));
        let given = request.headers().get("x-signature").unwrap_or_default();
        if !constant_time_eq(wanted.as_bytes(), given.as_bytes()) {
            return Ok(InboundCheck::Refused);
        }
        let body: Value = request.json()?;
        Ok(InboundCheck::Delivery(body["id"].as_str().unwrap().to_owned()))
    }

    async fn receive(
        &self,
        _: &TenantContext,
        transaction: &TenantTx,
        request: &InboundRequest,
    ) -> Result<InboundAnswer, Error> {
        let body: Value = request.json()?;
        transaction
            .sql("INSERT INTO mart_orders (tenant_id, id, event) VALUES (:tenant, :id, :e)")
            .bind("id", Uuid::now_v7())
            .bind("e", body["id"].as_str().unwrap().to_owned())
            .execute()
            .await?;
        assert!(body["panic"].is_null(), "receiver bug");
        if body["busy"] == true {
            return Err(Error::too_many_requests("mart.busy", "Busy."));
        }
        let answer = &body["answer"];
        Ok(InboundAnswer::text(
            u16::try_from(answer["status"].as_u64().unwrap_or(200)).unwrap(),
            answer["type"].as_str().unwrap_or("application/json"),
            answer["body"].as_str().unwrap_or(r#"{"ok":true}"#),
        ))
    }
}

struct Polite(Mart);

#[autoxide_kernel::async_trait]
impl InboundReceiver for Polite {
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

/// Trần chung theo địa chỉ gọi hồi một lượt mỗi phút thay vì mười lượt mỗi giây: nó đếm theo giờ thật, nên với mức mặc định câu trả lời
/// của một request tuỳ máy chạy nhanh hay chậm. Mức dồn vẫn là mặc định (60).
fn steady(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder.setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "1")
}

/// 150 request từ `ip` tới `path` có bị trần chung chặn khi hết mức dồn không. Đếm số request bị chặn, không nhìn riêng request cuối: nó có
/// thể đúng là lượt vừa hồi.
async fn held_back(app: &TestApp, ip: &str, path: &str) -> bool {
    let mut stopped = 0;
    for _ in 0..150 {
        let answer = send_from(app, ip, path, "wrong", json!({}), &[]).await;
        stopped += usize::from(code(&answer).1 == "rate_limited");
    }
    stopped >= 75
}

async fn orders(tenant: &TenantContext) -> Vec<String> {
    let read = tenant.db().read_latest();
    let sql = "SELECT event FROM mart_orders WHERE tenant_id = :tenant ORDER BY id";
    let rows: Vec<(String,)> = read.sql(sql).all().await.unwrap();
    rows.into_iter().map(|(event,)| event).collect()
}

fn signature(secret: &str, body: &str) -> String {
    hex(&hmac_sha256(secret.as_bytes(), body.as_bytes()))
}

async fn send_from(
    app: &TestApp,
    ip: &str,
    path: &str,
    secret: &str,
    body: Value,
    extra: &[(&str, &str)],
) -> TestResponse {
    let body = body.to_string();
    let mut request = app.post(path).without_idempotency_key();
    request = request.header("x-client-ip", ip).header("x-signature", &signature(secret, &body));
    for (name, value) in extra {
        request = request.header(name, value);
    }
    request.bytes(body).send().await.unwrap()
}

async fn send(app: &TestApp, path: &str, secret: &str, body: Value) -> (u16, String) {
    code_or_text(&send_from(app, "203.0.113.7", path, secret, body, &[]).await)
}

fn code_or_text(answer: &TestResponse) -> (u16, String) {
    if answer.header_all("content-type") == ["application/problem+json"] {
        code(answer)
    } else {
        (answer.status_code().as_u16(), answer.text())
    }
}

fn received() -> (u16, String) {
    (200, r#"{"ok":true}"#.to_owned())
}

fn problem(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

fn builder<'t>(test: &'t TestDatabase, mart: &Mart) -> TestAppBuilder<'t> {
    TestApp::builder(test)
        .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "x-client-ip")
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .module(mart.clone())
        .tenant("a")
}

async fn status(app: &TestApp, tenant: &TenantContext, status: &str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write
        .sql("UPDATE kernel_tenants SET status = :s WHERE id = :id")
        .bind("s", status.to_owned())
        .bind("id", tenant.id().as_uuid())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
    app.registry().invalidate(tenant.id());
}

/// Khách không nhận được lúc này (đang được dựng, tạm khoá): nhà cung cấp được bảo gửi lại hay nhận đúng lý
/// do, và khách khác dùng chung secret không bao giờ nhận thay.
#[tokio::test]
async fn khach_bi_chan_thi_thong_bao_khong_roi_sang_khach_khac() {
    TestDatabase::run(async |test| {
        let mart = Mart::default();
        let app = builder(test, &mart).tenant("b").build().await.unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        for tenant in [&a, &b] {
            mart.sign_for(tenant, "secret");
        }
        let to_a = path_of(&app, &a, &SALES).await;
        let sale = async |id: &str| send(&app, &to_a, "secret", json!({"id": id})).await;
        assert_eq!(sale("first").await, received());

        status(&app, &a, "provisioning").await;
        // Cả đơn mới lẫn đơn A đã nhận.
        assert_eq!(sale("new").await, problem(503, "tenant_maintenance"));
        assert_eq!(sale("first").await, problem(503, "tenant_maintenance"));
        status(&app, &a, "suspended").await;
        assert_eq!(sale("new").await, problem(403, "tenant_suspended"));
        // Người không ký đúng không biết được khách đang tạm khoá.
        let forged = send(&app, &to_a, "wrong", json!({"id": "x"})).await;
        assert_eq!(forged, problem(401, "inbound.refused"));

        status(&app, &a, "active").await;
        assert_eq!(sale("new").await, received());
        assert_eq!(orders(&a).await, ["first", "new"]);
        assert!(orders(&b).await.is_empty());
    })
    .await
    .unwrap();
}

/// Khách bị tạm khoá, đặt chỉ đọc hay xoá trong lúc máy chủ chờ thân của thông báo: không gì được ghi, như khi khách đã ở trạng thái đó
/// từ trước.
#[tokio::test]
async fn khach_bi_chan_trong_luc_cho_than_thi_khong_ghi_gi() {
    TestDatabase::run(async |test| {
        let mart = Mart::default();
        let app = builder(test, &mart).build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        mart.sign_for(&a, "s");
        let path = path_of(&app, &a, &SALES).await;
        let states = [
            ("read-only", problem(403, "tenant_read_only")),
            ("suspended", problem(403, "tenant_suspended")),
            ("provisioning", problem(503, "tenant_maintenance")),
            ("deleted", problem(404, "inbound.webhook_unknown")),
        ];
        for (state, expected) in states {
            let body = json!({"id": state}).to_string();
            let request = app.post(&path).without_idempotency_key();
            let request = request.header("x-signature", &signature("s", &body));
            let (asked, changed) = (Arc::new(AtomicBool::new(false)), Arc::default());
            let (asks, ready): (_, Arc<AtomicBool>) = (Arc::clone(&asked), Arc::clone(&changed));
            // Máy chủ hỏi mảnh đầu nghĩa là đã nhận địa chỉ và đang chờ thân: mảnh rỗng tới khi khách đổi trạng thái xong.
            let mut rest = Some(body.into_bytes());
            let request = request.chunks(std::iter::from_fn(move || {
                asks.store(true, Ordering::SeqCst);
                if ready.load(Ordering::SeqCst) { rest.take() } else { Some(Vec::new()) }
            }));
            let change = async {
                while !asked.load(Ordering::SeqCst) {
                    tokio::task::yield_now().await;
                }
                if state == "read-only" {
                    app.set_read_only("a", true).await.unwrap();
                } else {
                    status(&app, &a, state).await;
                }
                changed.store(true, Ordering::SeqCst);
                std::future::pending::<()>().await;
            };
            // Request bị trả lời trước khi ai chờ thân thì đỏ ở đây, không treo vì chờ mãi một mảnh không ai hỏi.
            let answer = tokio::select! {
                answer = request.send() => answer,
                () = change => unreachable!(),
            };
            assert!(changed.load(Ordering::SeqCst), "{state}: the body was never awaited");
            assert_eq!(code_or_text(&answer.unwrap()), expected, "{state}");
            assert!(orders(&a).await.is_empty(), "{state}");
            if state == "read-only" {
                app.set_read_only("a", false).await.unwrap();
            }
            status(&app, &a, "active").await;
        }
        assert_eq!(send(&app, &path, "s", json!({"id": "read-only"})).await, received());
    })
    .await
    .unwrap();
}

/// Mỗi thông báo mở khách khác đúng một lần trong số đo, dù khách được mở lại sau khi thân tới.
#[tokio::test]
async fn moi_thong_bao_mot_luot_mo_khach_khac() {
    TestDatabase::run(async |test| {
        let mart = Mart::default();
        let app = builder(test, &mart).build().await.unwrap();
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let opened = || -> Vec<String> {
            let text = handle.render();
            let lines = text.lines().filter(|line| {
                line.starts_with("kernel_cross_tenant_access_total{") && !line.contains("sweep")
            });
            lines.map(str::to_owned).collect()
        };
        let count = |lines: &[String]| -> u64 {
            lines.iter().map(|line| line.rsplit(' ').next().unwrap().parse::<u64>().unwrap()).sum()
        };
        for tenant in [app.tenant("a").await.unwrap(), app.default_tenant()] {
            mart.sign_for(&tenant, "s");
            let path = path_of(&app, &tenant, &SALES).await;
            let before = count(&opened());
            assert_eq!(send(&app, &path, "s", json!({"id": "1"})).await, received());
            assert_eq!(count(&opened()) - before, 1, "{:?}", opened());
        }
    })
    .await
    .unwrap();
}

/// Trần của webhook đếm riêng từng khách.
#[tokio::test]
async fn moi_khach_mot_bo_dem() {
    TestDatabase::run(async |test| {
        let mart = Mart::default();
        let app = builder(test, &mart).tenant("b").build().await.unwrap();
        for slug in ["a", "b"] {
            let tenant = app.tenant(slug).await.unwrap();
            mart.sign_for(&tenant, "s");
            let polite = path_of(&app, &tenant, &POLITE).await;
            for id in ["1", "2"] {
                assert_eq!(send(&app, &polite, "s", json!({"id": id})).await, received());
            }
            let limited = send(&app, &polite, "s", json!({"id": "3"})).await;
            assert_eq!(limited, problem(429, "inbound.rate_limited"));
        }
    })
    .await
    .unwrap();
}

/// Một đợt thông báo thật gửi cùng lúc trong khi máy chủ phải chờ: không cái nào bị trần chung chặn. Đợt đầu tới lúc máy chủ vừa khởi
/// động (chưa đọc khoá gốc cũ, chỉ có khi đặt `AUTOXIDE_SECRET_KEY`), các đợt sau tới lúc bản nhớ của khách hết hạn, dù nhà cung cấp
/// gọi qua tên miền nào, hay khi thân tới sau header.
#[tokio::test]
async fn dot_thong_bao_that_phai_cho_khong_bi_tran_chung_chan() {
    TestDatabase::run(async |test| {
        let mart = Mart::default();
        let builder = steady(builder(test, &mart)).domain("a", "shop.test");
        let builder = builder.setting("AUTOXIDE_SECRET_KEY", &"ab".repeat(32));
        let app = builder.build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        mart.sign_for(&a, "s");
        let sales = path_of(&app, &a, &SALES).await;
        let waits = ["just started", "tenant", "other host", "tenant's host", "body"];
        for (index, wait) in waits.into_iter().enumerate() {
            let hosts: &[(&str, &str)] = match wait {
                "other host" => &[("host", "api.platform.test")],
                "tenant's host" => &[("host", "shop.test")],
                _ => &[],
            };
            // Mỗi đợt một địa chỉ gọi, để đợt này không dùng hết trần của webhook ở đợt kia.
            let ip = format!("203.0.113.{index}");
            // Giữ mọi kết nối của pool đọc tới khi request cuối đã chạy lượt đầu: không request nào đọc xong database sớm hơn, nên
            // cả đợt cùng chờ, dù máy nhanh hay chậm. Thân tới sau (`chunks`) thì tự nhường lượt, không cần giữ.
            let mut held = Vec::new();
            for _ in 0..if wait == "body" { 0 } else { app.database().read_pool_size() } {
                held.push(app.database().read().begin().await.unwrap());
            }
            let started = AtomicUsize::new(0);
            let sent = (0..200).map(|number| {
                let (app, a, sales, ip, started) = (&app, &a, &sales, &ip, &started);
                async move {
                    started.fetch_add(1, Ordering::SeqCst);
                    if !matches!(wait, "just started" | "body") {
                        app.registry().invalidate(a.id());
                        app.registry().invalidate_domain("shop.test");
                    }
                    let body = json!({"id": format!("{index}-{number}")});
                    let answer = if wait == "body" {
                        let body = body.to_string();
                        let request = app.post(sales).without_idempotency_key();
                        let request = request.header("x-client-ip", ip);
                        let request = request.header("x-signature", &signature("s", &body));
                        request.chunks([body.into_bytes()]).send().await.unwrap()
                    } else {
                        send_from(app, ip, sales, "s", body, hosts).await
                    };
                    code_or_text(&answer)
                }
            });
            let release = async {
                while started.load(Ordering::SeqCst) < 200 {
                    tokio::task::yield_now().await;
                }
                for transaction in held {
                    transaction.rollback().await.unwrap();
                }
            };
            let sent = futures_util::future::join_all(sent);
            let (answers, ()) = futures_util::future::join(sent, release).await;
            let refused = answers.iter().filter(|answer| **answer != received()).count();
            assert_eq!(refused, 0, "{wait}: {:?}", answers.last());
        }
    })
    .await
    .unwrap();
}

/// Ai có một địa chỉ thật cũng không gửi được không giới hạn: vượt trần của webhook, hay khách đang bảo trì, thì trần chung theo
/// địa chỉ gọi lại áp dụng. Nhiều thông báo thật gửi cùng lúc thì không bị nó chặn.
#[tokio::test]
async fn dia_chi_that_khong_phai_duong_vuot_tran() {
    TestDatabase::run(async |test| {
        let mart = Mart::default();
        let app = steady(builder(test, &mart)).build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        mart.sign_for(&a, "s");
        let (sales, polite) = (path_of(&app, &a, &SALES).await, path_of(&app, &a, &POLITE).await);
        let sent = (0..200).map(|index| send(&app, &sales, "s", json!({"id": index.to_string()})));
        for answer in futures_util::future::join_all(sent).await {
            assert_eq!(answer, received());
        }
        assert!(held_back(&app, "198.51.100.1", &polite).await);
        // Bên nhận tự trả 429: trần của webhook đã đếm, trần chung không đếm thêm.
        for index in 0..100 {
            let body = json!({"id": format!("busy-{index}"), "busy": true});
            assert_eq!(send(&app, &sales, "s", body).await, problem(429, "mart.busy"));
        }
        assert_eq!(send(&app, &sales, "s", json!({"id": "after"})).await, received());
        // Không khách nào nhận được lúc này: đang bảo trì, đã xoá.
        for (state, ip) in [("provisioning", "198.51.100.2"), ("deleted", "198.51.100.3")] {
            status(&app, &a, state).await;
            assert!(held_back(&app, ip, &polite).await, "{state}");
        }
    })
    .await
    .unwrap();
}

/// Bên nhận panic hay trả lời thứ không gửi được: không gì được ghi, kể cả dấu đã nhận, nên gửi lại là được nhận. Như nhau trên
/// hai database.
#[tokio::test]
async fn hong_giua_chung_khong_de_lai_gi() {
    TestDatabase::run(async |test| {
        let mart = Mart::default();
        let app = builder(test, &mart).build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        mart.sign_for(&a, "s");
        let path = path_of(&app, &a, &SALES).await;
        let faults = [
            ("panic", json!({"panic": true})),
            ("not a success", json!({"answer": {"status": 302}})),
            ("informational", json!({"answer": {"status": 199}})),
            ("no status", json!({"answer": {"status": 1000}})),
            ("header injection", json!({"answer": {"type": "text/plain\r\nset-cookie: a=b"}})),
            ("long type", json!({"answer": {"type": "a".repeat(101)}})),
            ("over 4 KiB", json!({"answer": {"body": "é".repeat(2049)}})),
            ("nul", json!({"answer": {"body": "a\0b"}})),
        ];
        for (id, mut body) in faults.clone() {
            body["id"] = json!(id);
            let answer = send(&app, &path, "s", body).await;
            assert_eq!(answer, problem(500, "internal_error"), "{id}");
        }
        // Mã rỗng: mọi thông báo sẽ trùng nhau.
        assert_eq!(
            send(&app, &path, "s", json!({"id": " "})).await,
            problem(500, "internal_error")
        );
        assert!(orders(&a).await.is_empty(), "{:?}", orders(&a).await);
        for (id, _) in &faults {
            assert_eq!(send(&app, &path, "s", json!({"id": id})).await, received(), "{id}");
        }
        assert_eq!(orders(&a).await.len(), faults.len());
        // Đúng trần, kể cả chữ nhiều byte.
        let fits = json!({"id": "fits", "answer": {"body": "é".repeat(2048)}});
        assert_eq!(send(&app, &path, "s", fits).await.0, 200);

        // Dò địa chỉ bằng `HEAD` không phải là một thông báo.
        let request = app.request(autoxide_testkit::http::Method::HEAD, &path);
        assert_eq!(request.send().await.unwrap().status_code().as_u16(), 204);

        // Gửi lại trong lúc bản sao đọc đang trễ: vẫn đúng câu trả lời của lần đầu.
        test.freeze_reads(a.database()).await.unwrap();
        let odd = json!({"id": "odd", "answer": {"status": 202, "body": "\"first\""}});
        let first = send(&app, &path, "s", odd).await;
        assert_eq!(first, (202, "\"first\"".to_owned()));
        assert_eq!(send(&app, &path, "s", json!({"id": "odd"})).await, first);
    })
    .await
    .unwrap();
}

/// Trần chung của máy chủ theo địa chỉ gọi (mặc định 60 request dồn) không áp cho địa chỉ webhook thật: một nhà cung cấp gửi cho
/// mọi khách từ một IP. Địa chỉ bịa thì vẫn bị tính. Header nào của nhà cung cấp cũng không chặn thông báo thật.
#[tokio::test]
async fn khach_nay_khong_lam_nghen_khach_kia_va_header_la() {
    TestDatabase::run(async |test| {
        let mart = Mart::default();
        let app = steady(builder(test, &mart).tenant("b")).build().await.unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        mart.sign_for(&a, "a");
        mart.sign_for(&b, "b");
        let (to_a, to_b) = (path_of(&app, &a, &SALES).await, path_of(&app, &b, &SALES).await);
        for index in 0..150 {
            let body = json!({"id": format!("n-{index}")});
            assert_eq!(send(&app, &to_a, "a", body).await, received(), "{index}");
        }
        assert_eq!(send(&app, &to_b, "b", json!({"id": "first"})).await, received());

        let forged = format!("{}/t{}.nope", SALES.path(), Uuid::now_v7().simple());
        assert!(held_back(&app, "198.51.100.9", &forged).await);

        for (index, header) in [
            ("authorization", "Bearer provider-secret"),
            ("authorization", "Basic YTpi"),
            ("idempotency-key", "\"unterminated"),
            ("idempotency-key", "evt_1"),
            ("origin", "https://provider.example"),
            ("autoxide-tenant", "nobody"),
            ("autoxide-tenant", "b"),
            ("content-type", "application/xml; charset=broken"),
            ("accept", "text/plain"),
            ("if-none-match", "*"),
            ("x-forwarded-for", "not an ip"),
        ]
        .into_iter()
        .enumerate()
        {
            let body = json!({"id": format!("h-{index}")});
            let answer = send_from(&app, "203.0.113.8", &to_a, "a", body, &[header]).await;
            assert_eq!((answer.status_code().as_u16(), answer.text()), received(), "{header:?}");
        }
        assert_eq!((orders(&a).await.len(), orders(&b).await.len()), (161, 1));
    })
    .await
    .unwrap();
}

#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Log, tới mức chi tiết nhất, không có thân, query, chữ ký, mã thông báo hay địa chỉ của webhook.
#[tokio::test]
async fn log_khong_lo_gi_cua_webhook() {
    TestDatabase::run(async |test| {
        let mart = Mart::default();
        let app = builder(test, &mart).build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        mart.sign_for(&a, "s");
        let path = path_of(&app, &a, &SALES).await;
        let lines = Lines::default();
        let writer = lines.clone();
        let subscriber = crate::http_log::json_subscriber(
            tracing::level_filters::LevelFilter::TRACE,
            move || writer.clone(),
        );
        let guard = autoxide_testkit::thread_subscriber(subscriber);
        let hooked = format!("{path}?q=QUERYMARK");
        for (secret, body) in [
            ("s", json!({"id": "IDMARK", "x": "BODYMARK"})),
            ("s", json!({"id": "IDMARK", "x": "BODYMARK"})),
            ("wrong", json!({"id": "IDMARK", "x": "BODYMARK"})),
            ("s", json!({"id": "IDMARK2", "x": "BODYMARK", "answer": {"status": 302}})),
        ] {
            send(&app, &hooked, secret, body).await;
        }
        let broken = "{not json BODYMARK";
        let signed = signature("s", broken);
        let request = app.post(&hooked).header("x-signature", &signed);
        assert_eq!(code(&request.bytes(broken).send().await.unwrap()).0, 400);
        drop(guard);
        let text = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("inbound webhook received"));
        assert!(text.contains("inbound webhook not received"));
        let token = path.rsplit('.').next().unwrap();
        for mark in ["BODYMARK", "QUERYMARK", "IDMARK", token, &signed] {
            let found = text.lines().find(|line| line.contains(mark));
            assert_eq!(found, None, "{mark}");
        }
    })
    .await
    .unwrap();
}
