//! Test thanh toán của `ledger` (cả SQLite và Postgres): webhook sai chữ ký không lưu, webhook gửi
//! lại đồng thời chỉ xử lý một lần, đối tác không trả lời rồi gửi lại cùng `reference`, hoàn tiền
//! đồng thời không vượt số đã thu, đối soát báo thiếu và lệch, xử lý tay một mục chờ.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{DEFAULT_TENANT, root_of};
use autoxide_kernel::unstable::payment::{PaymentGateway, StatementKind, StatementLine};
use autoxide_testkit::{FakePaymentGateway, TestApp, TestDatabase};
use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{AccountKey, Counterparty, Ledger, NewPayment, NewRefund};

const ALL: [&str; 4] =
    ["ledger.read", "ledger.payments_create", "ledger.refunds_create", "ledger.reconcile"];

async fn app(test: &TestDatabase) -> (TestApp, Arc<FakePaymentGateway>) {
    let gateway = Arc::new(FakePaymentGateway::new());
    let app = TestApp::builder(test)
        .user("cashier", 1, &ALL)
        .contribute::<dyn PaymentGateway>(gateway.clone())
        .module(crate::module())
        .build()
        .await
        .unwrap();
    (app, gateway)
}

fn ledger(app: &TestApp) -> Arc<dyn Ledger> {
    app.api::<dyn Ledger>().unwrap()
}

fn vnd(minor: i64) -> Money {
    Money::new(minor, Currency::VND)
}

async fn call(app: &TestApp, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let method = Method::from_bytes(method.as_bytes()).unwrap();
    let mut request = app.request(method, &format!("/api/v1/ledger{uri}")).token("cashier");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status(), body)
}

async fn webhook(app: &TestApp, signed: (Vec<(String, String)>, Vec<u8>)) -> StatusCode {
    let (headers, body) = signed;
    let mut request = app.request(Method::POST, "/api/v1/ledger/webhooks/fake").bytes(body);
    request = request.header("content-type", "application/json");
    for (name, value) in &headers {
        request = request.header(name, value);
    }
    request.send().await.unwrap().status()
}

/// Chạy hết job đang chờ (xử lý thông báo, niêm phong…).
async fn drain(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    for _ in 0..5 {
        if worker.run_once().await.unwrap() == 0 {
            break;
        }
    }
}

async fn pay(app: &TestApp, amount: i64, reference: &str) -> crate::api::Payment {
    let tenant = app.default_tenant();
    let payment =
        NewPayment::new(root_of(DEFAULT_TENANT), "card", vnd(amount), "Order", "demo", reference);
    ledger(app).create_payment(&tenant, Actor::system(), payment).await.unwrap().into_inner()
}

async fn clearing(app: &TestApp) -> i64 {
    let key = AccountKey::new(root_of(DEFAULT_TENANT), "clearing.gateway", Currency::VND)
        .with_counterparty(Counterparty::new("partner", "fake"));
    ledger(app).balance(&app.default_tenant(), key, None).await.unwrap().minor()
}

async fn status(app: &TestApp, id: Uuid) -> String {
    ledger(app).payment(&app.default_tenant(), id).await.unwrap().unwrap().status
}

async fn exceptions(app: &TestApp) -> Vec<Value> {
    let (_, listed) = call(app, "GET", "/exceptions?status=open", None).await;
    listed["data"].as_array().unwrap().clone()
}

#[tokio::test]
async fn webhook_sai_chu_ky_tra_401_va_khong_luu() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let payment = pay(&app, 100_000, "P-1").await;
        let (headers, mut body) = gateway.paid(payment.id, vnd(100_000), "evt-1");
        body.push(b' ');
        assert_eq!(webhook(&app, (headers, body)).await, StatusCode::UNAUTHORIZED);
        // Chữ ký đúng nhưng quá cửa sổ thời gian: phát lại bị chặn.
        let stale = FakePaymentGateway::signed(
            &json!({"event_id": "evt-2", "kind": "payment_succeeded", "provider_ref": payment.provider_ref,
                    "amount": 100_000, "currency": "VND"}),
            Timestamp::now().as_unix_seconds() - 3600,
        );
        assert_eq!(webhook(&app, stale).await, StatusCode::UNAUTHORIZED);
        drain(&app).await;
        assert_eq!(status(&app, payment.id).await, "pending");
        assert_eq!(clearing(&app).await, 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn webhook_gui_lai_dong_thoi_chi_xu_ly_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let payment = pay(&app, 250_000, "P-1").await;
        assert!(payment.checkout_url.is_some());
        let signed = gateway.paid(payment.id, vnd(250_000), "evt-1");
        let statuses = futures_like_join(&app, signed, 8).await;
        assert!(statuses.iter().all(|status| *status == StatusCode::OK), "{statuses:?}");
        // Một thông báo khác (mã khác) cho cùng thanh toán cũng không ghi thêm.
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(250_000), "evt-2")).await,
            StatusCode::OK
        );
        drain(&app).await;
        assert_eq!(status(&app, payment.id).await, "succeeded");
        assert_eq!(clearing(&app).await, 250_000);
        let (_, entries) = call(&app, "GET", "/entries?source_module=ledger", None).await;
        assert_eq!(entries["data"].as_array().unwrap().len(), 1, "{entries}");
        // Thông báo "thất bại" đến muộn không làm lùi trạng thái.
        let failed = gateway.webhook(&json!({"event_id": "evt-3", "kind": "payment_failed",
            "provider_ref": payment.provider_ref, "amount": 250_000, "currency": "VND"}));
        assert_eq!(webhook(&app, failed).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(status(&app, payment.id).await, "succeeded");
    })
    .await
    .unwrap();
}

/// Gửi cùng webhook `times` lần cùng lúc (các future chạy xen nhau, đủ để đụng nhau ở database).
async fn futures_like_join(
    app: &TestApp,
    signed: (Vec<(String, String)>, Vec<u8>),
    times: usize,
) -> Vec<StatusCode> {
    futures_util::future::join_all((0..times).map(|_| webhook(app, signed.clone()))).await
}

#[tokio::test]
async fn doi_tac_khong_tra_loi_roi_gui_lai_cung_reference() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        gateway.fail_next(1);
        let body = json!({"method": "card", "amount": {"amount": "50000", "currency": "VND"},
                          "description": "Order 7", "reference": "P-7", "source_id": "order-7"});
        let (status, answer) = call(&app, "POST", "/payments", Some(body.clone())).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
        assert_eq!(answer["code"], "payment.provider_unavailable");
        let (status, again) = call(&app, "POST", "/payments", Some(body.clone())).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert!(again["data"]["checkout_url"].as_str().is_some(), "{again}");
        let (status, third) = call(&app, "POST", "/payments", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(third["data"]["id"], again["data"]["id"]);
        assert_eq!(gateway.payments.lock().unwrap().len(), 1);
        let (_, listed) = call(&app, "GET", "/payments?source_id=order-7", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hoan_tien_dong_thoi_khong_vuot_so_da_thu() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let payment = pay(&app, 100_000, "P-1").await;
        assert_eq!(webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-1")).await, StatusCode::OK);
        drain(&app).await;
        let tenant = app.default_tenant();
        let tasks: Vec<_> = (0..12)
            .map(|index| {
                let (ledger, tenant) = (ledger(&app), tenant.clone());
                tokio::spawn(async move {
                    let refund = NewRefund::new(payment.id, vnd(30_000), "Returned", format!("R-{index}"));
                    ledger.refund(&tenant, Actor::system(), refund).await
                })
            })
            .collect();
        let mut ok = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => ok += 1,
                Err(error) => assert_eq!(error.code(), "ledger.refund_exceeds_payment"),
            }
        }
        assert_eq!(ok, 3);
        let found = ledger(&app).payment(&tenant, payment.id).await.unwrap().unwrap();
        assert_eq!(found.refunded.minor(), 90_000);
        assert_eq!(clearing(&app).await, 10_000);
        // Qua REST: vượt số còn lại → 422.
        let (status, answer) = call(
            &app,
            "POST",
            &format!("/payments/{}/refunds", payment.id),
            Some(json!({"amount": {"amount": "20000", "currency": "VND"}, "reason": "More", "reference": "R-X"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["code"], "ledger.refund_exceeds_payment");
        let (_, detail) = call(&app, "GET", &format!("/payments/{}", payment.id), None).await;
        assert_eq!(detail["data"]["refunds"].as_array().unwrap().len(), 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_soat_bao_thieu_va_lech_roi_xu_ly_tay() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let today = Timestamp::now().date_utc();
        // A: đã thu qua webhook, có trong sao kê (kèm phí). B: webhook lạc, sao kê có → ghi như đã thu.
        // C: đã thu nhưng sao kê không có. D: sao kê báo số khác. E: sao kê có giao dịch lạ.
        let a = pay(&app, 100_000, "A").await;
        let b = pay(&app, 200_000, "B").await;
        let c = pay(&app, 300_000, "C").await;
        let d = pay(&app, 400_000, "D").await;
        for (found, event) in [(&a, "evt-a"), (&c, "evt-c")] {
            let signed = gateway.paid(found.id, found.amount, event);
            assert_eq!(webhook(&app, signed).await, StatusCode::OK);
        }
        drain(&app).await;
        let line = |id: &str, found: &crate::api::Payment, amount: i64| {
            StatementLine::new(
                id,
                found.provider_ref.clone().unwrap(),
                StatementKind::Payment,
                vnd(amount),
                today,
            )
        };
        gateway.set_statement(vec![
            line("L-a", &a, 100_000).fee(vnd(1_100)),
            line("L-b", &b, 200_000),
            line("L-d", &d, 399_000),
            StatementLine::new("L-e", "fake_unknown", StatementKind::Payment, vnd(5_000), today),
        ]);
        let (status, run) =
            call(&app, "POST", "/reconciliations", Some(json!({"date": today}))).await;
        assert_eq!(status, StatusCode::CREATED, "{run}");
        assert_eq!(run["data"]["lines"], 4);
        assert_eq!(run["data"]["matched"], 2);
        assert_eq!(status_of(&app, b.id).await, "succeeded");
        assert_eq!(status_of(&app, d.id).await, "needs_review");
        let open = exceptions(&app).await;
        let kinds: Vec<&str> = open.iter().map(|item| item["kind"].as_str().unwrap()).collect();
        for kind in ["missing_in_statement", "amount_mismatch", "unknown_in_statement"] {
            assert!(kinds.contains(&kind), "{kinds:?}");
        }
        // Phí cổng ghi giảm `clearing.gateway`.
        assert_eq!(clearing(&app).await, 100_000 + 200_000 + 300_000 - 1_100);
        // Chạy lại cùng ngày: không thêm dòng, không mở trùng.
        let (status, _) =
            call(&app, "POST", "/reconciliations", Some(json!({"date": today}))).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(exceptions(&app).await.len(), open.len());
        assert_eq!(clearing(&app).await, 600_000 - 1_100);
        // Xử lý tay. `match` khi đối tác thu khác số phải thu: từ chối, D vẫn chờ xem xét.
        let mismatch = open.iter().find(|item| item["kind"] == "amount_mismatch").unwrap();
        let resolve_uri = format!("/exceptions/{}/resolve", mismatch["id"].as_str().unwrap());
        let (status, refused) = call(
            &app,
            "POST",
            &resolve_uri,
            Some(json!({"action": "match", "payment_id": d.id, "note": "Partner short-paid"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(refused["code"], "ledger.amount_differs");
        assert_eq!(status_of(&app, d.id).await, "needs_review");
        // Thanh toán khác với thanh toán mục chờ nêu: từ chối, kể cả khi xác nhận riêng.
        let (status, refused) = call(
            &app,
            "POST",
            &resolve_uri,
            Some(json!({"action": "accept_received", "payment_id": c.id})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(status_of(&app, c.id).await, "succeeded");
        // Giao dịch lạ 5 000 không ghi được cho thanh toán đã thu, cũng không thành số khác.
        let unknown = open.iter().find(|item| item["kind"] == "unknown_in_statement").unwrap();
        let (status, refused) = call(
            &app,
            "POST",
            &format!("/exceptions/{}/resolve", unknown["id"].as_str().unwrap()),
            Some(json!({"action": "match", "payment_id": a.id})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(refused["code"], "ledger.payment_state");
        assert_eq!(clearing(&app).await, 600_000 - 1_100);
        // Xác nhận riêng: ghi đúng số thực thu, event mang số thực thu.
        let (status, resolved) = call(
            &app,
            "POST",
            &resolve_uri,
            Some(json!({"action": "accept_received", "payment_id": d.id, "note": "Short-paid"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{resolved}");
        assert_eq!(resolved["data"]["status"], "resolved");
        assert_eq!(resolved["data"]["resolution"], "accept_received");
        assert_eq!(status_of(&app, d.id).await, "succeeded");
        assert_eq!(clearing(&app).await, 600_000 - 1_100 + 399_000);
        assert_eq!(succeeded_amount(&app, d.id).await, "399000");
    })
    .await
    .unwrap();
}

/// Số tiền (`amount.amount`) của event `ledger.payment_succeeded` cho thanh toán `id`.
async fn succeeded_amount(app: &TestApp, id: Uuid) -> String {
    use sea_orm::{ConnectionTrait, Statement};
    let read = app.database().read();
    let sql = "SELECT payload FROM ledger_events WHERE name = 'ledger.payment_succeeded'";
    let rows =
        read.query_all_raw(Statement::from_string(read.get_database_backend(), sql)).await.unwrap();
    let payloads: Vec<Value> = rows
        .iter()
        .map(|row| serde_json::from_str(&row.try_get::<String>("", "payload").unwrap()).unwrap())
        .filter(|payload: &Value| payload["payment_id"] == json!(id))
        .collect();
    assert_eq!(payloads.len(), 1, "{payloads:?}");
    payloads[0]["amount"]["amount"].as_str().unwrap().to_owned()
}

async fn status_of(app: &TestApp, id: Uuid) -> String {
    status(app, id).await
}

#[tokio::test]
async fn so_tien_khac_va_tien_ve_tre_vao_hang_cho() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let short = pay(&app, 100_000, "S").await;
        assert_eq!(
            webhook(&app, gateway.paid(short.id, vnd(90_000), "evt-s")).await,
            StatusCode::OK
        );
        drain(&app).await;
        assert_eq!(status(&app, short.id).await, "needs_review");
        assert_eq!(clearing(&app).await, 0);
        let kinds: Vec<String> = exceptions(&app)
            .await
            .iter()
            .map(|item| item["kind"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(kinds, ["amount_mismatch"]);
        // Không cấu hình cổng → lỗi rõ.
        let tenant = app.default_tenant();
        let other = NewPayment::new(root_of(DEFAULT_TENANT), "card", vnd(1), "X", "demo", "N")
            .provider("vnpay");
        let error = ledger(&app).create_payment(&tenant, Actor::system(), other).await.unwrap_err();
        assert_eq!(error.code(), "ledger.gateway_not_configured");
    })
    .await
    .unwrap();
}

/// Rà soát bảo mật 2026-11 (L-6): nhận thiếu rồi người duyệt chấp nhận số đã nhận — trần hoàn là số
/// đã thu, không phải số phải thu (hoàn theo số phải thu là trả ra nhiều hơn tiền đã vào).
#[tokio::test]
async fn nhan_thieu_roi_chap_nhan_thi_hoan_toi_da_so_da_thu() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let short = pay(&app, 100_000, "S").await;
        assert_eq!(
            webhook(&app, gateway.paid(short.id, vnd(90_000), "evt-s")).await,
            StatusCode::OK
        );
        drain(&app).await;
        let open = exceptions(&app).await;
        let uri = format!("/exceptions/{}/resolve", open[0]["id"].as_str().unwrap());
        let body = json!({"action": "accept_received", "payment_id": short.id});
        let (code, resolved) = call(&app, "POST", &uri, Some(body)).await;
        assert_eq!(code, StatusCode::OK, "{resolved}");
        assert_eq!(status(&app, short.id).await, "succeeded");
        let tenant = app.default_tenant();
        let too_much = NewRefund::new(short.id, vnd(95_000), "Returned", "R-1");
        let error = ledger(&app).refund(&tenant, Actor::system(), too_much).await.unwrap_err();
        assert_eq!(error.code(), "ledger.refund_exceeds_payment");
        let all = NewRefund::new(short.id, vnd(90_000), "Returned", "R-2");
        ledger(&app).refund(&tenant, Actor::system(), all).await.unwrap();
    })
    .await
    .unwrap();
}

/// UT-6: đối tác báo hỏng rồi lại báo đã thu (sai thứ tự): vẫn ghi thu, và mở `late_payment` ở hàng chờ
/// như tiền về sau hạn — module nguồn có thể đã mở lượt thu khác, người vận hành phải thấy. Hoàn đủ qua
/// đối tác thì mục tự đóng; chưa hoàn (vd đối tác từ chối) thì mục còn mở.
#[tokio::test]
async fn hong_roi_lai_bao_da_thu_thi_vao_hang_cho() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let payment = pay(&app, 100_000, "F").await;
        let provider_ref = gateway.provider_ref(payment.id).unwrap();
        let failed = gateway.webhook(&json!({
            "event_id": "evt-f", "kind": "payment_failed", "provider_ref": provider_ref,
            "payment_id": payment.id, "amount": 100_000, "currency": "VND", "reason": "declined",
        }));
        assert_eq!(webhook(&app, failed).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(status(&app, payment.id).await, "failed");
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-p")).await,
            StatusCode::OK
        );
        drain(&app).await;
        assert_eq!(status(&app, payment.id).await, "succeeded");
        assert_eq!(clearing(&app).await, 100_000);
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "late_payment");
        assert_eq!(open[0]["subject"], format!("ledger.payment:{}", payment.id));

        // Hoàn một phần: mục vẫn mở. Module nguồn hoàn nốt qua đối tác: mục tự đóng, không người xử lý.
        let tenant = app.default_tenant();
        let part = NewRefund::new(payment.id, vnd(40_000), "superseded_payment", "R-part");
        ledger(&app).refund(&tenant, Actor::system(), part).await.unwrap();
        assert_eq!(exceptions(&app).await.len(), 1);
        let rest = NewRefund::new(payment.id, vnd(60_000), "superseded_payment", "R-rest");
        ledger(&app).refund(&tenant, Actor::system(), rest).await.unwrap();
        assert!(exceptions(&app).await.is_empty());
        let (_, closed) = call(&app, "GET", "/exceptions?status=resolved", None).await;
        let closed = &closed["data"][0];
        assert_eq!(closed["kind"], "late_payment", "{closed}");
        assert_eq!(closed["resolution"], "refunded");
        assert!(closed["resolved_by"].is_null());
    })
    .await
    .unwrap();
}

/// UT-6 (rà #591): `expires_by` rút hạn của lượt thu (không kéo dài); đã qua thì từ chối. Tiền về sau hạn
/// khi lượt thu còn `pending` (job hết hạn chưa chạy) vẫn mở `late_payment`.
#[tokio::test]
async fn expires_by_rut_han_va_tien_ve_sau_han_vao_hang_cho() {
    use crate::entity::payment;
    use autoxide_kernel::tenancy::ScopeExt as _;
    use jiff::SignedDuration;
    use sea_orm::sea_query::Expr;
    use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};

    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let soon = Timestamp::now() + SignedDuration::from_mins(5);
        let capped =
            NewPayment::new(root_of(DEFAULT_TENANT), "card", vnd(100_000), "Order", "demo", "C")
                .expires_by(soon);
        let made = ledger(&app).create_payment(&tenant, Actor::system(), capped).await.unwrap();
        let made = made.into_inner();
        assert!(made.expires_at <= soon, "{} > {soon}", made.expires_at);
        let later = Timestamp::now() + SignedDuration::from_hours(24 * 30);
        let long = NewPayment::new(root_of(DEFAULT_TENANT), "card", vnd(1), "Order", "demo", "L")
            .expires_by(later);
        let long = ledger(&app).create_payment(&tenant, Actor::system(), long).await.unwrap();
        assert!(long.into_inner().expires_at < later, "không kéo dài quá hạn thường");
        let past = NewPayment::new(root_of(DEFAULT_TENANT), "card", vnd(1), "Order", "demo", "P")
            .expires_by(Timestamp::now() - SignedDuration::from_mins(1));
        let refused =
            ledger(&app).create_payment(&tenant, Actor::system(), past).await.unwrap_err();
        assert_eq!(refused.code(), "validation_failed");

        // Hạn đã qua mà job hết hạn chưa chạy (còn `pending`): tiền về vẫn là muộn.
        let write = tenant.db().begin_write().await.unwrap();
        payment::Entity::update_many()
            .col_expr(
                payment::Column::ExpiresAt,
                Expr::value(Timestamp::now() - SignedDuration::from_mins(1)),
            )
            .filter(payment::Column::Id.eq(made.id))
            .scoped(&tenant)
            .exec(&write)
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(status(&app, made.id).await, "pending");
        assert_eq!(
            webhook(&app, gateway.paid(made.id, vnd(100_000), "evt-c")).await,
            StatusCode::OK
        );
        drain(&app).await;
        assert_eq!(status(&app, made.id).await, "succeeded");
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "late_payment");
    })
    .await
    .unwrap();
}

/// UT-6 (rà #591, M3): đối tác báo từ chối một lượt hoàn → lượt hoàn `failed`, trả số đã giữ chỗ, và mở mục
/// `refund_failed` ở hàng chờ (một lần dù thông báo tới lại). Lượt hoàn sau qua đối tác trả đủ khoản thì mục
/// tự đóng.
#[tokio::test]
async fn doi_tac_tu_choi_hoan_thi_mo_muc_refund_failed() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let payment = pay(&app, 100_000, "RF").await;
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-p")).await,
            StatusCode::OK
        );
        drain(&app).await;
        assert!(exceptions(&app).await.is_empty());

        gateway.refunds_pending(true);
        let first = NewRefund::new(payment.id, vnd(100_000), "cancelled", "R-1");
        let first = ledger(&app).refund(&tenant, Actor::system(), first).await.unwrap();
        let first = first.into_inner();
        assert_eq!(first.status, "pending");
        let refused = json!({
            "event_id": "evt-rf", "kind": "refund_failed", "payment_id": payment.id,
            "provider_ref": gateway.provider_ref(payment.id).unwrap(),
            "refund_provider_ref": format!("fake_refund_{}", first.id.simple()),
            "amount": 100_000, "currency": "VND",
        });
        for _ in 0..2 {
            assert_eq!(webhook(&app, gateway.webhook(&refused)).await, StatusCode::OK);
            drain(&app).await;
        }
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "refund_failed");
        assert_eq!(open[0]["subject"], format!("ledger.payment:{}", payment.id));
        assert_eq!(open[0]["details"]["refund_id"], json!(first.id));

        // Số đã giữ chỗ được trả: hoàn lại đủ khoản qua đối tác được, và mục tự đóng.
        gateway.refunds_pending(false);
        let again = NewRefund::new(payment.id, vnd(100_000), "cancelled", "R-2");
        let again = ledger(&app).refund(&tenant, Actor::system(), again).await.unwrap();
        assert_eq!(again.into_inner().status, "succeeded");
        assert!(exceptions(&app).await.is_empty());
        let (_, closed) = call(&app, "GET", "/exceptions?status=resolved", None).await;
        assert_eq!(closed["data"][0]["kind"], "refund_failed", "{closed}");
        assert_eq!(closed["data"][0]["resolution"], "refunded");
    })
    .await
    .unwrap();
}

/// UT-6 (rà #591, M3): lượt thu về muộn đã có mục `late_payment` mở; lượt hoàn của nó bị từ chối thì không
/// mở thêm mục thứ hai cho cùng khoản tiền.
#[tokio::test]
async fn hoan_tien_ve_muon_bi_tu_choi_khong_mo_muc_trung() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let payment = pay(&app, 100_000, "LF").await;
        let provider_ref = gateway.provider_ref(payment.id).unwrap();
        let failed = gateway.webhook(&json!({
            "event_id": "evt-f", "kind": "payment_failed", "provider_ref": provider_ref,
            "payment_id": payment.id, "amount": 100_000, "currency": "VND", "reason": "declined",
        }));
        assert_eq!(webhook(&app, failed).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-p")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.refunds_pending(true);
        let refund = NewRefund::new(payment.id, vnd(100_000), "late_payment", "R-late");
        let refund = ledger(&app).refund(&tenant, Actor::system(), refund).await.unwrap();
        let refused = json!({
            "event_id": "evt-rf", "kind": "refund_failed", "payment_id": payment.id,
            "provider_ref": provider_ref,
            "refund_provider_ref": format!("fake_refund_{}", refund.into_inner().id.simple()),
            "amount": 100_000, "currency": "VND",
        });
        assert_eq!(webhook(&app, gateway.webhook(&refused)).await, StatusCode::OK);
        drain(&app).await;
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "late_payment");
    })
    .await
    .unwrap();
}

/// UT-6 (rà #591, M2): cùng luật "về muộn" ở mọi đường — mục chờ ghi được thành "đã thu" cho thanh toán đối
/// tác đã báo hỏng (trước đây trả 409 `ledger.payment_state`), và việc ghi đó mở `late_payment`.
#[tokio::test]
async fn muc_cho_ghi_thu_duoc_cho_thanh_toan_da_hong() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let payment = pay(&app, 100_000, "MF").await;
        let provider_ref = gateway.provider_ref(payment.id).unwrap();
        let failed = gateway.webhook(&json!({
            "event_id": "evt-f", "kind": "payment_failed", "provider_ref": provider_ref,
            "payment_id": payment.id, "amount": 100_000, "currency": "VND", "reason": "declined",
        }));
        assert_eq!(webhook(&app, failed).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(status(&app, payment.id).await, "failed");
        // Đối tác báo thu sai số: mục `amount_mismatch` (thanh toán giữ `failed`).
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(90_000), "evt-p")).await,
            StatusCode::OK
        );
        drain(&app).await;
        let open = exceptions(&app).await;
        let item = open.iter().find(|item| item["kind"] == "amount_mismatch").unwrap();
        let (code, body) = call(
            &app,
            "POST",
            &format!("/exceptions/{}/resolve", item["id"].as_str().unwrap()),
            Some(json!({"action": "accept_received", "payment_id": payment.id})),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(status(&app, payment.id).await, "succeeded");
        let open = exceptions(&app).await;
        assert!(open.iter().any(|item| item["kind"] == "late_payment"), "{open:?}");
    })
    .await
    .unwrap();
}

/// Rà #591 V-mới: lỗi của chính yêu cầu hoàn (vượt số còn lại, sai tiền tệ) chỉ trả lỗi — không mở mục bảo
/// người vận hành hoàn tay một số sai.
#[tokio::test]
async fn loi_cua_yeu_cau_hoan_khong_mo_muc_cho() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let payment = pay(&app, 300_000, "OV").await;
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(300_000), "evt-p")).await,
            StatusCode::OK
        );
        drain(&app).await;
        let over = NewRefund::new(payment.id, vnd(400_000), "typo", "R-over");
        let refused = ledger(&app).refund(&tenant, Actor::system(), over).await.unwrap_err();
        assert_eq!(refused.code(), "ledger.refund_exceeds_payment");
        let usd = NewRefund::new(payment.id, Money::new(100, Currency::USD), "typo", "R-usd");
        let refused = ledger(&app).refund(&tenant, Actor::system(), usd).await.unwrap_err();
        assert!(crate::api::refund_refused(&refused), "{}", refused.code());
        assert!(exceptions(&app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Rà #591 N-a: module nguồn báo giữ khoản về muộn (`keep_late_payment`) đóng mục `late_payment` (`kept`) —
/// trừ khi khoản đã có lượt hoàn đang chờ hay hỏng (nguồn vừa đổi ý): mục còn mở.
#[tokio::test]
async fn giu_khoan_ve_muon_dong_muc_tru_khi_dang_hoan() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let late = |payment: &crate::api::Payment, event: &str| {
            let provider_ref = gateway.provider_ref(payment.id).unwrap();
            gateway.webhook(&json!({
                "event_id": event, "kind": "payment_failed", "provider_ref": provider_ref,
                "payment_id": payment.id, "amount": 100_000, "currency": "VND", "reason": "declined",
            }))
        };
        // Hai khoản về sau khi đối tác đã báo hỏng: hai mục `late_payment`.
        let kept = pay(&app, 100_000, "K").await;
        let refunding = pay(&app, 100_000, "N").await;
        for (payment, n) in [(&kept, "1"), (&refunding, "2")] {
            assert_eq!(webhook(&app, late(payment, &format!("evt-f{n}"))).await, StatusCode::OK);
            drain(&app).await;
            let paid = gateway.paid(payment.id, vnd(100_000), &format!("evt-p{n}"));
            assert_eq!(webhook(&app, paid).await, StatusCode::OK);
            drain(&app).await;
        }
        assert_eq!(exceptions(&app).await.len(), 2);
        // Khoản thứ hai đang được hoàn (đối tác chưa trả lời).
        gateway.refunds_pending(true);
        let refund = NewRefund::new(refunding.id, vnd(100_000), "late_payment", "R-n");
        ledger(&app).refund(&tenant, Actor::system(), refund).await.unwrap();

        for _ in 0..2 {
            ledger(&app).keep_late_payment(&tenant, kept.id).await.unwrap();
            ledger(&app).keep_late_payment(&tenant, refunding.id).await.unwrap();
        }
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["subject"], format!("ledger.payment:{}", refunding.id));
        let (_, closed) = call(&app, "GET", "/exceptions?status=resolved", None).await;
        assert_eq!(closed["data"].as_array().unwrap().len(), 1, "{closed}");
        assert_eq!(closed["data"][0]["subject"], format!("ledger.payment:{}", kept.id));
        assert_eq!(closed["data"][0]["resolution"], "kept");
    })
    .await
    .unwrap();
}

/// D-20261130-unclaimed-payments: `cancel_payments` đưa mọi lượt thu `pending` của một nguồn về `failed` (lượt của
/// nguồn khác, lượt đã thu giữ nguyên; gọi lại vô hại); tiền vẫn về cho lượt đã huỷ thì là tiền về muộn — mục
/// `late_payment` mở, như thông báo hỏng đến trước.
#[tokio::test]
async fn huy_luot_thu_cua_nguon_tien_ve_sau_la_ve_muon() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let of_source = |reference: &str, source: &str| {
            NewPayment::new(
                root_of(DEFAULT_TENANT),
                "card",
                vnd(100_000),
                "Period",
                "demo",
                reference,
            )
            .source_id(source.to_owned())
        };
        let mut made = Vec::new();
        for (reference, source) in [("C-1", "period-1"), ("C-2", "period-1"), ("C-3", "period-2")] {
            let payment = ledger(&app)
                .create_payment(&tenant, Actor::system(), of_source(reference, source))
                .await
                .unwrap()
                .into_inner();
            made.push(payment);
        }
        // Lượt thứ hai đã thu: không đổi.
        let paid = gateway.paid(made[1].id, vnd(100_000), "evt-c2");
        assert_eq!(webhook(&app, paid).await, StatusCode::OK);
        drain(&app).await;
        for _ in 0..2 {
            ledger(&app)
                .cancel_payments(&tenant, "demo", "period-1", "period_voided")
                .await
                .unwrap();
        }
        assert_eq!(status(&app, made[0].id).await, "failed");
        assert_eq!(status(&app, made[1].id).await, "succeeded");
        assert_eq!(status(&app, made[2].id).await, "pending");
        assert!(exceptions(&app).await.is_empty());

        // Đối tác vẫn thu lượt đã huỷ: tiền về muộn, mục `late_payment` cho người vận hành (module nguồn hoàn).
        let late = gateway.paid(made[0].id, vnd(100_000), "evt-c1");
        assert_eq!(webhook(&app, late).await, StatusCode::OK);
        drain(&app).await;
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "late_payment");
        assert_eq!(open[0]["subject"], format!("ledger.payment:{}", made[0].id));
    })
    .await
    .unwrap();
}

/// D-20261130-unclaimed-payments, với `ledger` thật: `refund_unclaimed` hoàn đúng số đã thu, mã cố định (gọi lại không
/// hoàn lần hai), không vượt phần còn lại (đã hoàn tay một phần), đóng mục `late_payment` khi hoàn đủ; lỗi của chính
/// yêu cầu (khác loại tiền) trả lỗi để event thử lại. `report_unclaimed` mở mục `late_payment` một lần.
#[tokio::test]
async fn hoan_khoan_khong_duoc_tinh_qua_ledger_that() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let ledger = ledger(&app);
        let paid = |payment: &crate::api::Payment, event: &str| {
            gateway.paid(payment.id, vnd(100_000), event)
        };

        // Mã cố định, gọi hai lần: hoàn một lần đúng số đã thu.
        let first = pay(&app, 100_000, "U-1").await;
        assert_eq!(webhook(&app, paid(&first, "evt-u1")).await, StatusCode::OK);
        drain(&app).await;
        for _ in 0..2 {
            crate::api::refund_unclaimed(
                ledger.as_ref(),
                &tenant,
                first.id,
                None,
                "not counted",
                "demo:1:unclaimed".to_owned(),
            )
            .await
            .unwrap();
        }
        let stored = ledger.payment(&tenant, first.id).await.unwrap().unwrap();
        assert_eq!(stored.refunded.minor(), 100_000);
        assert_eq!(stored.received.map(|money| money.minor()), Some(100_000));

        // Đã hoàn tay 30.000: chỉ hoàn phần còn lại 70.000 (không lỗi vượt số).
        let second = pay(&app, 100_000, "U-2").await;
        assert_eq!(webhook(&app, paid(&second, "evt-u2")).await, StatusCode::OK);
        drain(&app).await;
        let manual = NewRefund::new(second.id, vnd(30_000), "goodwill", "R-manual");
        ledger.refund(&tenant, Actor::system(), manual).await.unwrap();
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            second.id,
            Some(vnd(100_000)),
            "not counted",
            "demo:2:unclaimed".to_owned(),
        )
        .await
        .unwrap();
        assert_eq!(
            ledger.payment(&tenant, second.id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );

        // Khác loại tiền với lượt thu: lỗi của yêu cầu, trả lại (event thử lại), không mở mục.
        let third = pay(&app, 100_000, "U-3").await;
        assert_eq!(webhook(&app, paid(&third, "evt-u3")).await, StatusCode::OK);
        drain(&app).await;
        let error = crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            third.id,
            Some(Money::new(100, Currency::USD)),
            "not counted",
            "demo:3:unclaimed".to_owned(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "ledger.currency_mixed");
        assert!(exceptions(&app).await.is_empty());

        // Tiền về sau khi đối tác báo hỏng (mục `late_payment`), nguồn không tính: hoàn đủ thì mục tự đóng.
        let late = pay(&app, 100_000, "U-4").await;
        let provider_ref = gateway.provider_ref(late.id).unwrap();
        let failed = gateway.webhook(&json!({
            "event_id": "evt-u4f", "kind": "payment_failed", "provider_ref": provider_ref,
            "payment_id": late.id, "amount": 100_000, "currency": "VND", "reason": "declined",
        }));
        assert_eq!(webhook(&app, failed).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(webhook(&app, paid(&late, "evt-u4p")).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(exceptions(&app).await.len(), 1);
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            late.id,
            None,
            "not counted",
            "demo:4:unclaimed".to_owned(),
        )
        .await
        .unwrap();
        drain(&app).await;
        assert!(exceptions(&app).await.is_empty(), "{:?}", exceptions(&app).await);

        // `report_unclaimed`: một mục `late_payment`, gọi lại không mở thêm.
        for _ in 0..2 {
            ledger.report_unclaimed(&tenant, third.id, "underpaid").await.unwrap();
        }
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "late_payment");
        assert_eq!(open[0]["details"]["reason"], "underpaid");
    })
    .await
    .unwrap();
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct RetryRefundsNow {}

impl autoxide_kernel::job::Job for RetryRefundsNow {
    const KIND: &'static str = crate::refund_retry::RETRY_REFUNDS;
}

/// Đưa lượt hoàn `pending` về quá mốc "đứng yên" của lịch gửi lại.
async fn age_refunds(app: &TestApp, minutes: i64) {
    use sea_orm::ConnectionTrait;
    let write = app.database().write();
    let at = Timestamp::now() - autoxide_kernel::time::Duration::from_mins(minutes);
    let statement = autoxide_kernel::database::statement(
        write.get_database_backend(),
        "UPDATE ledger_refunds SET updated_at = $1 WHERE status = 'pending'",
        [at.into()],
    );
    write.execute_raw(statement).await.unwrap();
}

/// Kiểm độc lập #698, N1: đối tác không trả lời lần đầu (lượt hoàn đã giữ chỗ, `pending`, chưa mã đối tác) — gọi lại
/// `refund_unclaimed` gửi lại đúng lượt đó (không tính lại trần rồi bỏ cuộc); lượt treo không ai gọi lại thì lịch
/// `ledger.retry_refunds` gửi lại. Hai lượt chạy lịch cùng lúc chỉ gửi một lần; đối tác hoàn đúng một lần mỗi lượt.
#[tokio::test]
async fn luot_hoan_treo_duoc_gui_lai_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let ledger = ledger(&app);
        let sent = |id: Uuid| {
            let provider_ref = gateway.provider_ref(id).unwrap();
            gateway
                .refunds
                .lock()
                .unwrap()
                .iter()
                .filter(|intent| intent.payment_provider_ref == provider_ref)
                .count()
        };

        // Gọi lại `refund_unclaimed`.
        let first = pay(&app, 100_000, "T-1").await;
        assert_eq!(
            webhook(&app, gateway.paid(first.id, vnd(100_000), "evt-t1")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.fail_next(1);
        let reference = "demo:t1:unclaimed".to_owned();
        let error = crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            first.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap_err();
        assert!(!crate::api::refund_refused(&error), "{}", error.code());
        let stored =
            ledger.refund_by_reference(&tenant, first.id, &reference).await.unwrap().unwrap();
        assert_eq!(stored.status, "pending");
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            first.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap();
        let stored =
            ledger.refund_by_reference(&tenant, first.id, &reference).await.unwrap().unwrap();
        assert_eq!(stored.status, "succeeded");
        assert_eq!(stored.amount.minor(), 100_000);
        assert_eq!(sent(first.id), 1);

        // Lịch gửi lại, chạy hai lượt cùng lúc.
        let second = pay(&app, 100_000, "T-2").await;
        assert_eq!(
            webhook(&app, gateway.paid(second.id, vnd(100_000), "evt-t2")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.fail_next(1);
        let refund = NewRefund::new(second.id, vnd(100_000), "superseded", "orders:x:superseded");
        ledger.refund(&tenant, Actor::system(), refund).await.unwrap_err();
        assert_eq!(sent(second.id), 0);
        // Chưa đứng yên đủ lâu: lịch không gửi.
        run_retry_job(&app).await;
        assert_eq!(sent(second.id), 0);
        // Hai job của lịch trong cùng một lượt của worker (4 chỗ): không bảo đảm chạy chồng thật — tính đúng khi chồng
        // nhau do câu nhận việc có điều kiện, kiểm riêng ở `nhan_viec_gui_lai_chi_mot_ben`. Ở đây: chỉ gửi một lần.
        age_refunds(&app, 2).await;
        for _ in 0..2 {
            autoxide_kernel::job::JobQueue::new("ledger")
                .enqueue_database(
                    app.database().write(),
                    &RetryRefundsNow {},
                    autoxide_kernel::job::EnqueueOptions::default(),
                )
                .await
                .unwrap();
        }
        drain(&app).await;
        let stored = ledger
            .refund_by_reference(&tenant, second.id, "orders:x:superseded")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.status, "succeeded");
        assert_eq!(sent(second.id), 1, "sent once");
        assert_eq!(
            ledger.payment(&tenant, second.id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );

        // Treo quá lâu (đối tác không nhận suốt 6 giờ, lần gửi cuối vẫn lỗi tạm): kết quả mơ hồ — `unknown`, GIỮ phần
        // giữ chỗ, mục `refund_unknown` (mã lỗi cuối), không `refund_failed` (không mời hoàn tay).
        let third = pay(&app, 100_000, "T-3").await;
        assert_eq!(
            webhook(&app, gateway.paid(third.id, vnd(100_000), "evt-t3")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.fail_next(2);
        let refund = NewRefund::new(third.id, vnd(100_000), "superseded", "orders:y:superseded");
        ledger.refund(&tenant, Actor::system(), refund).await.unwrap_err();
        age_refunds_created(&app, 7).await;
        run_retry_job(&app).await;
        let stored = ledger
            .refund_by_reference(&tenant, third.id, "orders:y:superseded")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.status, "unknown");
        assert_eq!(sent(third.id), 0);
        assert_eq!(
            ledger.payment(&tenant, third.id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );
        let open = exceptions(&app).await;
        assert!(!open.iter().any(|item| item["kind"] == "refund_failed"), "{open:?}");
        let unknown = open.iter().find(|item| item["kind"] == "refund_unknown").unwrap();
        assert_eq!(unknown["details"]["refund_id"], json!(stored.id));
        assert_eq!(unknown["details"]["code"], "payment.provider_unavailable");
        // Lịch không gửi lại lượt `unknown`.
        age_refunds_created(&app, 8).await;
        run_retry_job(&app).await;
        assert_eq!(sent(third.id), 0);
    })
    .await
    .unwrap();
}

/// Lịch `ledger.retry_refunds` chạy qua hàng đợi job như khi máy chủ chạy thật.
async fn run_retry_job(app: &TestApp) {
    autoxide_kernel::job::JobQueue::new("ledger")
        .enqueue_database(
            app.database().write(),
            &RetryRefundsNow {},
            autoxide_kernel::job::EnqueueOptions::default(),
        )
        .await
        .unwrap();
    drain(app).await;
}

/// Đặt `created_at` và `updated_at` của lượt hoàn `pending` về `hours` giờ trước.
async fn age_refunds_created(app: &TestApp, hours: i64) {
    use sea_orm::ConnectionTrait;
    let write = app.database().write();
    let at = Timestamp::now() - autoxide_kernel::time::Duration::from_hours(hours);
    let statement = autoxide_kernel::database::statement(
        write.get_database_backend(),
        "UPDATE ledger_refunds SET created_at = $1, updated_at = $1 WHERE status = 'pending'",
        [at.into()],
    );
    write.execute_raw(statement).await.unwrap();
}

/// Câu nhận việc của lịch gửi lại: với cùng mốc "đứng yên", chỉ bên đầu tiên nhận được lượt hoàn — bên thứ hai (lượt
/// chạy lịch chồng lên) nhận `None` và không gửi. Đây là điểm quyết định khi hai lượt chạy cùng lúc.
#[tokio::test]
async fn nhan_viec_gui_lai_chi_mot_ben() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let payment = pay(&app, 100_000, "CL").await;
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-cl")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.fail_next(1);
        let refund = NewRefund::new(payment.id, vnd(100_000), "superseded", "R-claim");
        ledger(&app).refund(&tenant, Actor::system(), refund).await.unwrap_err();
        let stored = ledger(&app)
            .refund_by_reference(&tenant, payment.id, "R-claim")
            .await
            .unwrap()
            .unwrap();
        age_refunds(&app, 2).await;
        let stale = Timestamp::now() - crate::refund_retry::STALE_AFTER;
        let first =
            crate::service::LedgerService::claim_refund(&tenant, stored.id, stale).await.unwrap();
        let second =
            crate::service::LedgerService::claim_refund(&tenant, stored.id, stale).await.unwrap();
        assert!(first.is_some());
        assert!(second.is_none());
    })
    .await
    .unwrap();
}

/// Kiểm độc lập #698 vòng 3: đối tác NHẬN lệnh hoàn rồi phản hồi bị mất. Gửi lại nhận "đã nhận rồi"
/// (`*.refund_already_sent`) → `unknown`: giữ phần giữ chỗ, mục `refund_unknown`, không `refund_failed`, đối tác hoàn đúng
/// một lần, không lượt hoàn nào khác đi qua phần giữ chỗ. Đối tác báo kết quả sau (webhook theo id lượt hoàn): ghi nhận,
/// mục tự đóng. Đối tác báo "đã hoàn" cho lượt đã ghi hỏng: mở mục để đối chiếu.
#[tokio::test]
async fn ket_qua_hoan_mo_ho_khong_bao_gio_moi_hoan_tay() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let ledger = ledger(&app);
        let payment = pay(&app, 100_000, "LA").await;
        let provider_ref = gateway.provider_ref(payment.id).unwrap();
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-la")).await,
            StatusCode::OK
        );
        drain(&app).await;

        gateway.lose_refund_answers(1);
        let reference = "demo:la:unclaimed".to_owned();
        let error = crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            payment.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "payment.provider_unavailable");
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            payment.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap();
        let stored =
            ledger.refund_by_reference(&tenant, payment.id, &reference).await.unwrap().unwrap();
        assert_eq!(stored.status, "unknown");
        assert_eq!(gateway.refunds.lock().unwrap().len(), 1, "the partner refunded once");
        assert_eq!(
            ledger.payment(&tenant, payment.id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "refund_unknown");
        assert_eq!(open[0]["details"]["code"], "payment.refund_already_sent");
        // Phần giữ chỗ chặn mọi lượt hoàn khác (REST / MCP).
        let other = NewRefund::new(payment.id, vnd(1_000), "goodwill", "R-other");
        let refused = ledger.refund(&tenant, Actor::system(), other).await.unwrap_err();
        assert_eq!(refused.code(), "ledger.refund_exceeds_payment");
        // Gọi lại `refund_unclaimed`: lượt `unknown` là xong, không gửi lại.
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            payment.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap();
        assert_eq!(gateway.refunds.lock().unwrap().len(), 1);

        // Đối tác báo đã hoàn, theo id lượt hoàn (lượt chưa có mã của đối tác).
        let done = json!({
            "event_id": "evt-la-r", "kind": "refund_succeeded", "payment_id": payment.id,
            "provider_ref": provider_ref, "refund_provider_ref": stored.id.to_string(),
            "amount": 100_000, "currency": "VND",
        });
        assert_eq!(webhook(&app, gateway.webhook(&done)).await, StatusCode::OK);
        drain(&app).await;
        let stored =
            ledger.refund_by_reference(&tenant, payment.id, &reference).await.unwrap().unwrap();
        assert_eq!(stored.status, "succeeded");
        assert!(exceptions(&app).await.is_empty(), "{:?}", exceptions(&app).await);

        // Lượt đã ghi hỏng (đối tác báo từ chối) rồi đối tác lại báo đã hoàn: mục để đối chiếu, sổ không tự đổi.
        let second = pay(&app, 100_000, "LB").await;
        assert_eq!(
            webhook(&app, gateway.paid(second.id, vnd(100_000), "evt-lb")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.refunds_pending(true);
        let refund = NewRefund::new(second.id, vnd(100_000), "cancelled", "R-lb");
        let made = ledger.refund(&tenant, Actor::system(), refund).await.unwrap().into_inner();
        let notice = |kind: &str, event: &str| {
            gateway.webhook(&json!({
                "event_id": event, "kind": kind, "payment_id": second.id,
                "provider_ref": gateway.provider_ref(second.id).unwrap(),
                "refund_provider_ref": format!("fake_refund_{}", made.id.simple()),
                "amount": 100_000, "currency": "VND",
            }))
        };
        assert_eq!(webhook(&app, notice("refund_failed", "evt-lb-f")).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(webhook(&app, notice("refund_succeeded", "evt-lb-s")).await, StatusCode::OK);
        drain(&app).await;
        let open = exceptions(&app).await;
        let kinds: Vec<&str> = open.iter().filter_map(|item| item["kind"].as_str()).collect();
        assert!(kinds.contains(&"refund_failed") && kinds.contains(&"refund_unknown"), "{open:?}");
        assert_eq!(ledger.payment(&tenant, second.id).await.unwrap().unwrap().refunded.minor(), 0);
    })
    .await
    .unwrap();
}

/// Kiểm độc lập #698 N5: sai loại tiền là lỗi của chính yêu cầu, kiểm TRƯỚC khả năng hoàn của cổng — cổng không hoàn
/// được cũng không mở `refund_failed` với số sai loại tiền; đúng loại tiền thì mới mở mục (không đối tác nào hoàn được).
#[tokio::test]
async fn sai_loai_tien_bao_truoc_kha_nang_hoan_cua_cong() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let payment = pay(&app, 100_000, "CUR").await;
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-cur")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.without_refunds(true);
        let usd = NewRefund::new(payment.id, Money::new(100, Currency::USD), "typo", "R-usd");
        let refused = ledger(&app).refund(&tenant, Actor::system(), usd).await.unwrap_err();
        assert_eq!(refused.code(), "ledger.currency_mixed");
        assert!(exceptions(&app).await.is_empty());
        let vnd_refund = NewRefund::new(payment.id, vnd(100_000), "cancelled", "R-vnd");
        let refused = ledger(&app).refund(&tenant, Actor::system(), vnd_refund).await.unwrap_err();
        assert_eq!(refused.code(), "payment.not_supported");
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "refund_failed");
    })
    .await
    .unwrap();
}
