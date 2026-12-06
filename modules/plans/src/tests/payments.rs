//! Tiền thuê bao về qua `ledger.payment_succeeded`: chỉ coi kỳ là đã trả khi số thực thu đủ số phải
//! trả. `ledger` ghi nhận cả khoản thu thiếu (đối soát `accept_received`), nên event có thể mang số
//! nhỏ hơn số của kỳ.

use std::sync::Arc;

use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_ledger::api::testing::{FakeLedger, FakeLedgerModule};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::lifecycle::{call, ok, priced, sql, tick};

async fn app(test: &TestDatabase, ledger: FakeLedgerModule) -> TestApp {
    TestApp::builder(test)
        .setting("AUTOXIDE_PLANS_CACHE_SECONDS", "0")
        .module(ledger)
        .module(crate::module())
        .tenant("acme")
        .user("ops", 1, &["plans.plans.manage", "plans.subscriptions.manage"])
        .user_in("acme", "owner", 2, &["plans.billing.read", "plans.billing.manage"])
        .build()
        .await
        .unwrap()
}

/// `ledger.payment_succeeded` của kỳ `period` với số thực thu `amount` (lượt thu không qua sổ giả:
/// `plans` nhận kỳ qua `source_id`). Chưa giao: cần chạy dispatcher.
async fn succeed(ledger: &FakeLedger, tenant: &TenantContext, period: Uuid, amount: Money) {
    succeed_payment(ledger, tenant, period, Uuid::now_v7(), amount).await;
}

/// Như [`succeed`], với ID lượt thu `payment` của `ledger` (`provider_ref` theo ID — event đến lại thì trùng).
async fn succeed_payment(
    ledger: &FakeLedger,
    tenant: &TenantContext,
    period: Uuid,
    payment: Uuid,
    amount: Money,
) {
    let payload = json!({
        "payment_id": payment, "source_module": "plans", "source_id": period.to_string(),
        "provider_ref": format!("ref-{payment}"), "amount": amount,
    });
    ledger.record_payment_succeeded(tenant, payload).await.unwrap();
}

async fn renewal(app: &TestApp) -> Value {
    let periods = ok(app, Method::GET, "/plans/billing-periods", "owner", None).await;
    periods["data"].as_array().unwrap().iter().find(|p| p["kind"] == "renewal").unwrap().clone()
}

/// Kỳ thanh toán `id` của `acme`.
async fn period(app: &TestApp, id: Uuid) -> Value {
    let periods = ok(app, Method::GET, "/plans/billing-periods", "owner", None).await;
    let id = id.to_string();
    periods["data"].as_array().unwrap().iter().find(|p| p["id"] == id.as_str()).unwrap().clone()
}

/// Câu SQL không tham số trên database của khách vận hành (bảng hàng đợi của kernel).
async fn sql_tenant(app: &TestApp, text: &str) {
    use autoxide_kernel::db::Queries as _;
    let transaction = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    transaction.sql(text).execute().await.unwrap();
    transaction.commit().await.unwrap();
}

/// Lượt giao event chưa thành công (chờ thử lại hay đã vào dead-letter) của module `plans` ở khách vận hành.
async fn failed_deliveries(app: &TestApp) -> i64 {
    use autoxide_kernel::db::Queries as _;
    // Qua đường ghi (transaction ngắn chỉ đọc), như trước.
    let transaction = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let rows: Vec<(i64,)> = transaction
        .sql(
            "SELECT COUNT(*) AS n FROM kernel_event_deliveries WHERE subscriber = :subscriber \
             AND delivered_at IS NULL",
        )
        .bind("subscriber", "plans".to_owned())
        .all()
        .await
        .unwrap();
    transaction.rollback().await.unwrap();
    rows[0].0
}

async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

#[tokio::test]
async fn thu_thieu_khong_danh_dau_ky_da_tra() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(FakeLedger::new());
        let app = app(test, ledger.module()).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        let tenant = app.tenant("acme").await.unwrap().id();
        let body = json!({"plan_id": pro.0, "price_id": pro.1, "trial": false});
        let uri = format!("/plans/tenants/{tenant}/subscription");
        ok(&app, Method::PUT, &uri, "ops", Some(body)).await;
        sql(&app, "UPDATE plans_subscription SET current_period_end = '2000-01-01T00:00:00Z'")
            .await;
        tick(&app).await;
        let period = renewal(&app).await;
        assert_eq!(period["status"], "open");
        let id: Uuid = period["id"].as_str().unwrap().parse().unwrap();
        let operator = app.default_tenant();

        // Event của khách khác (vd một sandbox giả lập thông báo của đối tác) mang đúng `source_id`
        // của kỳ: không bao giờ đánh dấu đã trả — chỉ tiền ở khách vận hành mới tính.
        let acme = app.tenant("acme").await.unwrap();
        succeed(&ledger, &acme, id, Money::parse("199000", "VND").unwrap()).await;
        deliver(&app).await;
        assert_eq!(renewal(&app).await["status"], "open");

        // Thu thiếu (đối soát chấp nhận số thực nhận): kỳ vẫn mở.
        succeed(&ledger, &operator, id, Money::parse("150000", "VND").unwrap()).await;
        deliver(&app).await;
        assert_eq!(renewal(&app).await["status"], "open");
        // Khác loại tiền: không coi là đủ.
        succeed(&ledger, &operator, id, Money::parse("199000", "USD").unwrap()).await;
        deliver(&app).await;
        assert_eq!(renewal(&app).await["status"], "open");

        // Thu đủ: đã trả.
        succeed(&ledger, &operator, id, Money::parse("199000", "VND").unwrap()).await;
        deliver(&app).await;
        let paid = renewal(&app).await;
        assert_eq!(paid["status"], "paid", "{paid}");
    })
    .await
    .unwrap();
}

/// G15: `plans` tính khoản vào kỳ thì báo `ledger` giữ (`keep_late_payment`) — mục `late_payment` của khoản về muộn
/// đóng `kept`, không ai hoàn tay tiền của kỳ đã trả. Thu thiếu, event của khách khác, hay khoản khác đến sau khi kỳ
/// đã trả: không báo giữ (mục còn cho người vận hành). Event đến lại của chính khoản đã trả: báo lại (vô hại).
#[tokio::test]
async fn ky_da_tinh_khoan_thi_bao_ledger_giu() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(FakeLedger::new());
        let app = app(test, ledger.module()).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        let tenant = app.tenant("acme").await.unwrap().id();
        let body = json!({"plan_id": pro.0, "price_id": pro.1, "trial": false});
        let uri = format!("/plans/tenants/{tenant}/subscription");
        ok(&app, Method::PUT, &uri, "ops", Some(body)).await;
        sql(&app, "UPDATE plans_subscription SET current_period_end = '2000-01-01T00:00:00Z'")
            .await;
        tick(&app).await;
        let id: Uuid = renewal(&app).await["id"].as_str().unwrap().parse().unwrap();
        let operator = app.default_tenant();
        let acme = app.tenant("acme").await.unwrap();
        let full = Money::parse("199000", "VND").unwrap();

        succeed_payment(&ledger, &acme, id, Uuid::now_v7(), full).await;
        let short = Uuid::now_v7();
        succeed_payment(&ledger, &operator, id, short, Money::parse("150000", "VND").unwrap())
            .await;
        deliver(&app).await;
        assert!(ledger.kept().is_empty(), "{:?}", ledger.kept());

        let paid = Uuid::now_v7();
        succeed_payment(&ledger, &operator, id, paid, full).await;
        deliver(&app).await;
        assert_eq!(renewal(&app).await["status"], "paid");
        assert_eq!(ledger.kept(), vec![paid]);

        // Thu thiếu trước đó (người đối soát đã chấp nhận số thiếu): không tự hoàn, mở mục đối soát cho người vận
        // hành.
        assert_eq!(ledger.refunded(short), 0);
        assert_eq!(ledger.reported(), vec![(short, "underpaid".to_owned())]);
        assert_eq!(ledger.refunded(paid), 0);

        // Event đến lại của khoản đã trả kỳ: báo giữ lại, không hoàn. Khoản khác đến sau — kể cả cùng mã của đối tác
        // với khoản đã trả (L2: so theo id lượt thu, không theo mã đối tác): không tính, hoàn; đến lại không hoàn lần
        // hai.
        succeed_payment(&ledger, &operator, id, paid, full).await;
        let twice = Uuid::now_v7();
        let same_reference = json!({
            "payment_id": twice, "source_module": "plans", "source_id": id.to_string(),
            "provider_ref": format!("ref-{paid}"), "amount": full,
        });
        ledger.record_payment_succeeded(&operator, same_reference.clone()).await.unwrap();
        ledger.record_payment_succeeded(&operator, same_reference).await.unwrap();
        deliver(&app).await;
        assert_eq!(ledger.kept(), vec![paid, paid]);
        assert_eq!(ledger.refunded(paid), 0);
        assert_eq!(ledger.refunded(twice), 199_000);
        let refund =
            ledger.refunds().into_iter().find(|refund| refund.payment_id == twice).unwrap();
        assert_eq!(refund.reference, format!("plans:{id}:unclaimed:{twice}"));

        // H1: kỳ trả trước khi có cột `payment_id` (null) — event cũ của khoản đã trả đến lại (thử lại sau lỗi tạm,
        // chạy lại từ dead-letter): so mã đối tác như trước, không hoàn nhầm, báo giữ.
        sql(&app, "UPDATE plans_billing_period SET payment_id = NULL").await;
        succeed_payment(&ledger, &operator, id, paid, full).await;
        deliver(&app).await;
        assert_eq!(ledger.refunded(paid), 0);
        assert_eq!(ledger.kept(), vec![paid, paid, paid]);
    })
    .await
    .unwrap();
}

/// Kiểm độc lập #698, N2 / N4: kỳ trả tay (không có lượt thu `ledger`) rồi khoản của cổng đến với mã khác → không tự
/// hoàn, mở mục đối soát (có thể chính là khoản người vận hành đã ghi tay); khoản thu thiếu đến cho kỳ đã đóng → mục đối
/// soát, không hoàn.
#[tokio::test]
async fn ky_tra_tay_va_khoan_thieu_di_doi_soat() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(FakeLedger::new());
        let app = app(test, ledger.module()).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        let tenant = app.tenant("acme").await.unwrap().id();
        let body = json!({"plan_id": pro.0, "price_id": pro.1, "trial": false});
        let uri = format!("/plans/tenants/{tenant}/subscription");
        ok(&app, Method::PUT, &uri, "ops", Some(body)).await;
        sql(&app, "UPDATE plans_subscription SET current_period_end = '2000-01-01T00:00:00Z'")
            .await;
        tick(&app).await;
        let id: Uuid = renewal(&app).await["id"].as_str().unwrap().parse().unwrap();
        let operator = app.default_tenant();

        let mark = format!("/plans/billing-periods/{id}/mark-paid");
        ok(&app, Method::POST, &mark, "ops", Some(json!({"provider_reference": "BANK-1"}))).await;
        assert_eq!(renewal(&app).await["status"], "paid");

        let gateway = Uuid::now_v7();
        succeed_payment(&ledger, &operator, id, gateway, Money::parse("199000", "VND").unwrap())
            .await;
        let short = Uuid::now_v7();
        succeed_payment(&ledger, &operator, id, short, Money::parse("99000", "VND").unwrap()).await;
        deliver(&app).await;
        assert_eq!(ledger.refunded(gateway), 0);
        assert_eq!(ledger.refunded(short), 0);
        assert!(ledger.kept().is_empty());
        assert_eq!(
            ledger.reported(),
            vec![(gateway, "paid_by_hand".to_owned()), (short, "underpaid".to_owned())]
        );
        assert_eq!(failed_deliveries(&app).await, 0);
    })
    .await
    .unwrap();
}

/// huỷ kỳ thì lượt thu còn chờ của kỳ thôi chờ (`cancel_payments`); tiền vẫn về cho kỳ
/// đã huỷ (link còn hạn) thì không tính và được hoàn — không nằm im ở tài khoản người bán. Đối tác từ chối hoàn:
/// không lỗi (mục `refund_failed` của `ledger`), event không thử lại tới dead-letter.
#[tokio::test]
async fn huy_ky_thi_huy_luot_thu_va_hoan_tien_ve_sau() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(FakeLedger::new());
        let app = app(test, ledger.module()).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        let tenant = app.tenant("acme").await.unwrap().id();
        let body = json!({"plan_id": pro.0, "price_id": pro.1, "trial": false});
        let uri = format!("/plans/tenants/{tenant}/subscription");
        ok(&app, Method::PUT, &uri, "ops", Some(body)).await;
        sql(&app, "UPDATE plans_subscription SET current_period_end = '2000-01-01T00:00:00Z'")
            .await;
        tick(&app).await;
        let id: Uuid = renewal(&app).await["id"].as_str().unwrap().parse().unwrap();
        let operator = app.default_tenant();

        let void = format!("/plans/billing-periods/{id}/void");
        let voided = ok(&app, Method::POST, &void, "ops", None).await;
        assert_eq!(voided["data"]["status"], "void", "{voided}");
        assert_eq!(
            ledger.cancelled(),
            vec![("plans".to_owned(), id.to_string(), "period_voided".to_owned())]
        );

        let late = Uuid::now_v7();
        let full = Money::parse("199000", "VND").unwrap();
        succeed_payment(&ledger, &operator, id, late, full).await;
        succeed_payment(&ledger, &operator, id, late, full).await;
        deliver(&app).await;
        assert_eq!(period(&app, id).await["status"], "void");
        assert_eq!(ledger.refunded(late), 199_000, "hoàn một lần dù event đến hai lần");
        assert!(ledger.kept().is_empty());

        // Đối tác không hoàn được: listener trả `Ok` (`ledger` để lại mục `refund_failed` cho người vận hành) — không
        // có lượt giao hỏng nào của `plans` chờ thử lại.
        ledger.refuse_next_refunds(1);
        let refused = Uuid::now_v7();
        succeed_payment(&ledger, &operator, id, refused, full).await;
        deliver(&app).await;
        assert_eq!(ledger.refunded(refused), 0);
        assert_eq!(failed_deliveries(&app).await, 0);

        // Lỗi tạm khi hoàn (409, lượt hoàn đã giữ chỗ): listener trả lỗi — lượt giao của `plans` được giữ để thử
        // lại; lần thử lại gửi lại đúng lượt hoàn đã giữ (N1), hoàn một lần.
        ledger.conflict_next_refunds(1);
        let busy = Uuid::now_v7();
        succeed_payment(&ledger, &operator, id, busy, full).await;
        deliver(&app).await;
        assert_eq!(failed_deliveries(&app).await, 1);
        let refund = ledger.refunds().into_iter().find(|refund| refund.payment_id == busy).unwrap();
        assert_eq!(refund.status, "pending");
        sql_tenant(&app, "UPDATE kernel_event_deliveries SET next_attempt_at = created_at WHERE delivered_at IS NULL")
            .await;
        deliver(&app).await;
        assert_eq!(failed_deliveries(&app).await, 0);
        let refunds: Vec<_> =
            ledger.refunds().into_iter().filter(|refund| refund.payment_id == busy).collect();
        assert_eq!(refunds.len(), 1);
        assert_eq!(refunds[0].status, "succeeded");
        assert_eq!(ledger.refunded(busy), 199_000);
    })
    .await
    .unwrap();
}

/// Bước 71 G1: `ledger` / `invoices` là module thử nghiệm, không bật mặc định, còn
/// `plans` vẫn chính thức. Trả tiền một kỳ cần cả hai (tiền thu phải có hoá đơn): đủ thì lập lượt thu, thiếu một thì
/// `409 plans.invoicing_unavailable` nói rõ cách bật — gọi lại không giúp, kỳ vẫn mở. Cả SQLite và Postgres.
async fn pay_case(test: &TestDatabase, with_ledger: bool, with_invoices: bool) {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_PLANS_CACHE_SECONDS", "0")
        .provide::<dyn autoxide_address::api::AdministrativeUnits>(Arc::new(
        autoxide_address::api::testing::FakeAdministrativeUnits::sample(),
    ));
    let ledger = Arc::new(FakeLedger::new());
    if with_ledger {
        builder = builder.module(ledger.module());
    }
    if with_invoices {
        let invoices: Arc<dyn autoxide_invoices::api::Invoices> =
            Arc::new(super::invoicing::NoCancelInvoices::default());
        builder = builder.provide::<dyn autoxide_invoices::api::Invoices>(invoices);
    }
    let app = builder
        .module(crate::module())
        .tenant("acme")
        .user("ops", 1, &["plans.plans.manage", "plans.subscriptions.manage"])
        .user_in("acme", "owner", 2, &["plans.billing.read", "plans.billing.manage"])
        .build()
        .await
        .unwrap();
    let pro = priced(&app, "pro", 199_000, 0).await;
    let tenant = app.tenant("acme").await.unwrap().id();
    let body = json!({"plan_id": pro.0, "price_id": pro.1, "trial": false});
    let uri = format!("/plans/tenants/{tenant}/subscription");
    ok(&app, Method::PUT, &uri, "ops", Some(body)).await;
    sql(&app, "UPDATE plans_subscription SET current_period_end = '2000-01-01T00:00:00Z'").await;
    tick(&app).await;
    let period = renewal(&app).await;
    assert_eq!(period["status"], "open");
    if !with_invoices {
        // Không có `invoices`: kỳ không có hoá đơn, không lỗi.
        assert!(period["invoice_id"].is_null(), "{period}");
    }
    let profile = json!({
        "legal_name": "Cong ty TNHH Acme",
        "tax_code": "0101234567-001",
        "email": "billing@acme.example",
        "address": {"country": "VN", "province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"},
    });
    ok(&app, Method::PUT, "/plans/billing-profile", "owner", Some(profile)).await;

    let pay = format!("/plans/billing-periods/{}/pay", period["id"].as_str().unwrap());
    let (status, answer) =
        call(&app, Method::POST, &pay, "owner", Some(json!({"method": "vietqr"}))).await;
    if with_ledger && with_invoices {
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["data"]["status"], "pending", "{answer}");
    } else {
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["code"], "plans.invoicing_unavailable", "{answer}");
        let detail = answer["detail"].as_str().unwrap();
        assert!(detail.contains("`tax,ledger,invoices`"), "{detail}");
        assert!(detail.contains("AUTOXIDE_MODULES"), "{detail}");
        assert_eq!(renewal(&app).await["status"], "open");
    }
}

#[tokio::test]
async fn tra_ky_khi_ledger_va_invoices_bat_thi_lap_luot_thu() {
    TestDatabase::run(async |test| pay_case(test, true, true).await).await.unwrap();
}

#[tokio::test]
async fn tra_ky_khi_ledger_bat_ma_invoices_tat_thi_tu_choi() {
    TestDatabase::run(async |test| pay_case(test, true, false).await).await.unwrap();
}

#[tokio::test]
async fn tra_ky_khi_ledger_tat_thi_bao_ro_cach_bat() {
    TestDatabase::run(async |test| pay_case(test, false, false).await).await.unwrap();
}
