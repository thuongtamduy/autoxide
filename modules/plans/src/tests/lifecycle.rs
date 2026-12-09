//! Vòng đời thuê bao (bước 35 phần E / F): mỗi dòng của bảng vòng đời, thu tay, đổi / huỷ /
//! tiếp tục, mail nhắc không gửi trùng, job và lần thu tiền cùng lúc, bộ lọc danh sách khách. Thời
//! gian "trôi" bằng cách sửa mốc trong database rồi chạy worker (job dùng giờ thật).

mod reminders;

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::mail::Mailer;
pub(super) use autoxide_testkit::FakeMailer as Outbox;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

const OPS: [&str; 4] = [
    "plans.plans.manage",
    "plans.subscriptions.manage",
    "plans.subscriptions.read",
    "kernel.tenants.read",
];

pub(super) async fn app(test: &TestDatabase, mails: &Arc<Outbox>) -> TestApp {
    let mailer: Arc<dyn Mailer> = mails.clone();
    TestApp::builder(test)
        .setting("AUTOXIDE_PLANS_CACHE_SECONDS", "0")
        .provide::<dyn Mailer>(mailer)
        .module(crate::module())
        .tenant("acme")
        .user("ops", 1, &OPS)
        .user_in("acme", "owner", 2, &["plans.billing.read", "plans.billing.manage"])
        .build()
        .await
        .unwrap()
}

pub(super) async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

pub(super) async fn ok(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> Value {
    let (status, body) = call(app, method.clone(), uri, who, body).await;
    assert!(status.is_success(), "{method} {uri}: {status} {body}");
    body
}

/// Gói `code` giá `amount` VND mỗi tháng (0: không giá), dùng thử `trial` ngày.
pub(super) async fn priced(
    app: &TestApp,
    code: &str,
    amount: i64,
    trial: i32,
) -> (String, Option<String>) {
    let body = json!({"code": code, "name": code, "status": "active", "trial_days": trial, "grace_days": 7, "suspend_days": 30, "retention_days": 90});
    let plan = ok(app, Method::POST, "/plans/plans", "ops", Some(body)).await;
    let id = plan["data"]["id"].as_str().unwrap().to_owned();
    if amount == 0 {
        return (id, None);
    }
    let price = json!({"kind": "recurring", "interval": "month", "amount": {"amount": amount.to_string(), "currency": "VND"}});
    let plan =
        ok(app, Method::POST, &format!("/plans/plans/{id}/prices"), "ops", Some(price)).await;
    let price_id = plan["data"]["prices"][0]["id"].as_str().unwrap().to_owned();
    (id, Some(price_id))
}

async fn acme(app: &TestApp) -> TenantId {
    app.tenant("acme").await.unwrap().id()
}

/// Gán gói `plan` cho `acme`; không dùng thử mà gói có giá thì trả luôn kỳ đầu (test xét các bước sau kỳ đầu).
pub(super) async fn assign(app: &TestApp, plan: &(String, Option<String>), trial: bool) -> Value {
    let assigned = assign_unpaid(app, plan, trial).await;
    let periods = ok(app, Method::GET, "/plans/billing-periods", "owner", None).await;
    let initial = periods["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "initial" && row["status"] == "open")
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    for id in initial {
        let body = json!({"provider_reference": format!("TEST-INITIAL-{id}")});
        ok(app, Method::POST, &format!("/plans/billing-periods/{id}/mark-paid"), "ops", Some(body))
            .await;
    }
    assigned
}

/// Gán gói `plan` cho `acme`, để kỳ đầu (nếu có) chưa trả.
pub(super) async fn assign_unpaid(
    app: &TestApp,
    plan: &(String, Option<String>),
    trial: bool,
) -> Value {
    let tenant = acme(app).await;
    let body = json!({"plan_id": plan.0, "price_id": plan.1, "trial": trial});
    ok(app, Method::PUT, &format!("/plans/tenants/{tenant}/subscription"), "ops", Some(body)).await
}

pub(super) async fn sql(app: &TestApp, text: &str) {
    let transaction =
        autoxide_testkit::all_tenants(app.registry().control()).begin_write().await.unwrap();
    transaction.sql(text).execute().await.unwrap();
    transaction.commit().await.unwrap();
}

async fn status(app: &TestApp) -> String {
    let sub = ok(app, Method::GET, "/plans/subscription", "owner", None).await;
    sub["data"]["status"].as_str().unwrap().to_owned()
}

/// Chạy worker tới khi hết job (mỗi lượt chạy tối đa 4 job mỗi module; `plans` có 5 lịch).
pub(super) async fn tick(app: &TestApp) {
    // Lịch chỉ xếp một job mỗi khung giờ: xoá job đã xong để lượt này xếp lại (thời gian giả).
    sql(app, "DELETE FROM plans_jobs").await;
    let worker = app.modules().worker(4).unwrap();
    for _ in 0..5 {
        if worker.run_once().await.unwrap() == 0 {
            break;
        }
    }
}

const PAST: &str = "'2000-01-01T00:00:00Z'";

#[tokio::test]
async fn qua_han_an_han_thanh_tam_khoa_roi_tra_tien_thanh_active() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        assign(&app, &pro, false).await;
        assert_eq!(status(&app).await, "active");
        // Hết kỳ, kỳ kế chưa trả: quá hạn, có kỳ thanh toán `renewal` mở.
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = {PAST}")).await;
        tick(&app).await;
        assert_eq!(status(&app).await, "past_due");
        let periods = ok(&app, Method::GET, "/plans/billing-periods", "owner", None).await;
        let renewal = periods["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == "renewal")
            .unwrap()
            .clone();
        assert_eq!(
            (renewal["status"].clone(), renewal["amount"]["amount"].clone()),
            (json!("open"), json!("199000"))
        );
        // Hết ân hạn: tạm khoá, chỉ đọc.
        sql(&app, &format!("UPDATE plans_subscription SET grace_ends_at = {PAST}")).await;
        tick(&app).await;
        assert_eq!(status(&app).await, "suspended");
        let now = ok(&app, Method::GET, "/plans/entitlements", "owner", None).await;
        assert_eq!(now["data"]["access"], "read_only");
        // Danh sách khách lọc theo trạng thái thuê bao (bước 33 + 35).
        let list =
            ok(&app, Method::GET, "/kernel/tenants?subscription_status=suspended", "ops", None)
                .await;
        assert_eq!(list["data"].as_array().unwrap().len(), 1, "{list}");
        // Thu tay: đang dùng lại.
        let id = renewal["id"].as_str().unwrap();
        let body = json!({"provider_reference": "VCB-123"});
        ok(
            &app,
            Method::POST,
            &format!("/plans/billing-periods/{id}/mark-paid"),
            "ops",
            Some(body.clone()),
        )
        .await;
        assert_eq!(status(&app).await, "active");
        let (code, again) = call(
            &app,
            Method::POST,
            &format!("/plans/billing-periods/{id}/mark-paid"),
            "ops",
            Some(body),
        )
        .await;
        assert_eq!(
            (code, again["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.billing_period_not_payable"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tam_khoa_qua_han_thanh_huy_roi_qua_thoi_han_luu_thanh_xoa() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        assign(&app, &pro, false).await;
        sql(
            &app,
            &format!("UPDATE plans_subscription SET status = 'suspended', suspended_at = {PAST}"),
        )
        .await;
        tick(&app).await;
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["status"], "canceled");
        assert!(sub["data"]["delete_after"].is_string());
        // Đăng ký lại trước hạn xoá được (kỳ đầu phải trả).
        sql(&app, &format!("UPDATE plans_subscription SET delete_after = {PAST}")).await;
        tick(&app).await;
        let tenant = acme(&app).await;
        let sub =
            ok(&app, Method::GET, &format!("/plans/tenants/{tenant}/subscription"), "ops", None)
                .await;
        assert_eq!(sub["data"]["status"], "deleted");
        // Khách bị xoá hẳn: request tới khách nhận `tenant_not_found`; sổ khách giữ dòng
        // `deleted`; thuê bao (sổ sách của nhà vận hành) vẫn còn, như đã đọc ở trên.
        let (code, body) = call(&app, Method::GET, "/plans/entitlements", "owner", None).await;
        assert_eq!(
            (code, body["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("tenant_not_found")),
            "{body}"
        );
        let row = ok(&app, Method::GET, &format!("/kernel/tenants/{tenant}"), "ops", None).await;
        assert_eq!(row["data"]["status"], "deleted");
        // Lượt chạy sau không làm gì thêm.
        tick(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dung_thu_het_han_gia_0_thanh_active_va_huy_cuoi_ky_roi_tiep_tuc() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let free = priced(&app, "free", 0, 14).await;
        assign(&app, &free, true).await;
        assert_eq!(status(&app).await, "trialing");
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = {PAST}")).await;
        tick(&app).await;
        assert_eq!(status(&app).await, "active");
        // Khách huỷ cuối kỳ rồi đổi ý.
        let sub =
            ok(&app, Method::POST, "/plans/subscription/cancel", "owner", Some(json!({}))).await;
        assert_eq!(sub["data"]["cancel_at_period_end"], true);
        let sub = ok(&app, Method::POST, "/plans/subscription/resume", "owner", None).await;
        assert_eq!(sub["data"]["cancel_at_period_end"], false);
        // Huỷ cuối kỳ thật: hết kỳ thì huỷ.
        ok(
            &app,
            Method::POST,
            "/plans/subscription/cancel",
            "owner",
            Some(json!({"at_period_end": true})),
        )
        .await;
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = {PAST}")).await;
        tick(&app).await;
        assert_eq!(status(&app).await, "canceled");
        // Đăng ký lại trước hạn xoá.
        let sub = ok(&app, Method::POST, "/plans/subscription/resume", "owner", None).await;
        assert_eq!(sub["data"]["status"], "active");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ha_goi_doi_het_ky_nang_goi_lap_ky_ti_le() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 300_000, 0).await;
        let basic = priced(&app, "basic", 0, 0).await;
        let max = priced(&app, "max", 900_000, 0).await;
        assign(&app, &pro, false).await;
        // Hạ gói: hẹn tới hết kỳ.
        let body = json!({"plan_id": basic.0});
        let sub = ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
        assert_eq!(
            (sub["data"]["plan_id"].clone(), sub["data"]["scheduled_plan_id"].clone()),
            (json!(pro.0), json!(basic.0))
        );
        // Nâng gói: ngay, kèm kỳ tỉ lệ (chênh 600 000, gần trọn kỳ còn lại).
        let body = json!({"plan_id": max.0, "price_id": max.1});
        let sub = ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
        assert_eq!(
            (sub["data"]["plan_id"].clone(), sub["data"]["scheduled_plan_id"].clone()),
            (json!(max.0), Value::Null)
        );
        let periods = ok(&app, Method::GET, "/plans/billing-periods", "owner", None).await;
        let proration = periods["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == "proration")
            .unwrap()
            .clone();
        let amount: i64 = proration["amount"]["amount"].as_str().unwrap().parse().unwrap();
        assert!((590_000..=600_000).contains(&amount), "{amount}");
        // Hạ gói lần nữa, rồi hết kỳ (gói rẻ không giá: không phải trả): áp gói mới.
        let body = json!({"plan_id": basic.0});
        ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
        let id = proration["id"].as_str().unwrap();
        ok(&app, Method::POST, &format!("/plans/billing-periods/{id}/void"), "ops", None).await;
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = {PAST}")).await;
        tick(&app).await;
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(
            (sub["data"]["plan_id"].clone(), sub["data"]["status"].clone()),
            (json!(basic.0), json!("active"))
        );
    })
    .await
    .unwrap();
}

/// Gọi lại cùng lệnh đổi gói (mất phản hồi): không đổi gì thêm — không event, không kỳ tỉ lệ mới.
#[tokio::test]
async fn doi_goi_goi_lai_khong_doi_gi_them() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 300_000, 0).await;
        let max = priced(&app, "max", 900_000, 0).await;
        let basic = priced(&app, "basic", 0, 0).await;
        assign(&app, &pro, false).await;
        let changed = || super::store::events(&app, "plans.subscription_plan_changed");
        let up = json!({"plan_id": max.0, "price_id": max.1});
        let first =
            ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(up.clone())).await;
        let after_first = changed().await;
        let again = ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(up)).await;
        assert_eq!(again["data"], first["data"]);
        assert_eq!(changed().await, after_first, "gọi lại không ghi event");
        let periods = ok(&app, Method::GET, "/plans/billing-periods", "owner", None).await;
        let prorations =
            periods["data"].as_array().unwrap().iter().filter(|p| p["kind"] == "proration").count();
        assert_eq!(prorations, 1);
        // Hai lần gọi lại cùng lúc: vẫn một kỳ tỉ lệ, không event mới.
        let top = priced(&app, "top", 1_500_000, 0).await;
        let up = json!({"plan_id": top.0, "price_id": top.1});
        let path = "/plans/subscription/change";
        let before = changed().await;
        let (one, two) = tokio::join!(
            ok(&app, Method::POST, path, "owner", Some(up.clone())),
            ok(&app, Method::POST, path, "owner", Some(up)),
        );
        assert_eq!(one["data"]["plan_id"], two["data"]["plan_id"]);
        assert_eq!(changed().await, before + 1, "một lần đổi thật, lần kia không ghi gì");
        let periods = ok(&app, Method::GET, "/plans/billing-periods", "owner", None).await;
        let prorations =
            periods["data"].as_array().unwrap().iter().filter(|p| p["kind"] == "proration").count();
        // Lần đổi thật này lập đúng một kỳ (kể cả khi trùng giây với lần nâng trên), lần gọi lại không lập thêm.
        assert_eq!(prorations, 2, "{periods}");
        // Hạ gói hẹn hết kỳ: gọi lại cũng không đổi gì.
        let down = json!({"plan_id": basic.0});
        ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(down.clone())).await;
        let scheduled = changed().await;
        ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(down)).await;
        assert_eq!(changed().await, scheduled);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mail_nhac_khong_gui_trung() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        assign(&app, &pro, false).await;
        let body =
            json!({"plan_id": pro.0, "price_id": pro.1, "billing_email": "billing@acme.example"});
        ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
        // Kỳ hết sau 12 giờ: job lập kỳ kế và nhắc "còn 1 ngày" đúng một lần.
        sql(&app, "UPDATE plans_subscription SET current_period_end = CURRENT_TIMESTAMP").await;
        let soon = Timestamp::now() + Duration::from_hours(12);
        sql(
            &app,
            &format!("UPDATE plans_subscription SET current_period_end = '{}'", soon.to_rfc3339()),
        )
        .await;
        tick(&app).await;
        tick(&app).await;
        let sent = mails.sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].to, "billing@acme.example");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chuyen_trang_thai_va_nhan_tien_dong_thoi() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = Arc::new(app(test, &mails).await);
        let pro = priced(&app, "pro", 199_000, 0).await;
        assign(&app, &pro, false).await;
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = {PAST}")).await;
        tick(&app).await;
        assert_eq!(status(&app).await, "past_due");
        let periods = ok(&app, Method::GET, "/plans/billing-periods", "owner", None).await;
        let id = periods["data"][0]["id"].as_str().unwrap().to_owned();
        // Hết ân hạn đúng lúc nhận tiền: job và lần thu tiền chạy cùng lúc.
        sql(&app, &format!("UPDATE plans_subscription SET grace_ends_at = {PAST}")).await;
        let pay = {
            let app = app.clone();
            tokio::spawn(async move {
                let body = json!({"provider_reference": "VCB-9"});
                call(
                    &app,
                    Method::POST,
                    &format!("/plans/billing-periods/{id}/mark-paid"),
                    "ops",
                    Some(body),
                )
                .await
            })
        };
        let job = {
            let app = app.clone();
            tokio::spawn(async move { tick(&app).await })
        };
        let (paid, ran) = tokio::join!(pay, job);
        assert!(paid.unwrap().0.is_success());
        ran.unwrap();
        // Dù job chạy trước hay sau: kết quả là đang dùng (đã trả), không mất kỳ.
        assert_eq!(status(&app).await, "active");
    })
    .await
    .unwrap();
}

/// Job vòng đời chạy qua lý do đã khai (`plans.lifecycle`) và tìm thuê bao tới hạn trên bản đã commit mới nhất: bản sao
/// đọc trễ (đóng băng trước khi thuê bao tới hạn) không làm thuê bao tới hạn bị bỏ qua.
#[tokio::test]
async fn vong_doi_doc_ban_moi_nhat_khi_ban_sao_tre() {
    use crate::entity::subscription;
    use autoxide_kernel::db::Queries as _;
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let free = priced(&app, "free", 0, 14).await;
        assign(&app, &free, true).await;
        assert_eq!(status(&app).await, "trialing");
        test.freeze_reads(app.database()).await.unwrap();
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = {PAST}")).await;
        tick(&app).await;
        let row = autoxide_testkit::all_tenants(app.registry().control())
            .read_latest()
            .find::<subscription::Model>()
            .filter(subscription::Model::TENANT_ID.eq(crate::service::key(acme(&app).await)))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "active");
    })
    .await
    .unwrap();
}

/// Lịch gia hạn và lịch nhắc (lý do `plans.renewals` / `plans.reminders`) tìm việc trên bản đã commit mới nhất: thuê bao
/// sắp hết kỳ sau khi bản sao đọc ngừng theo kịp vẫn được lập kỳ gia hạn và nhắc đúng một lần.
#[tokio::test]
async fn gia_han_va_nhac_doc_ban_moi_nhat_khi_ban_sao_tre() {
    use crate::entity::billing_period;
    use autoxide_kernel::db::Queries as _;
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        assign(&app, &pro, false).await;
        let body =
            json!({"plan_id": pro.0, "price_id": pro.1, "billing_email": "billing@acme.example"});
        ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
        test.freeze_reads(app.database()).await.unwrap();
        let soon = Timestamp::now() + Duration::from_hours(12);
        sql(
            &app,
            &format!("UPDATE plans_subscription SET current_period_end = '{}'", soon.to_rfc3339()),
        )
        .await;
        tick(&app).await;
        tick(&app).await;
        let renewals = autoxide_testkit::all_tenants(app.registry().control())
            .read_latest()
            .find::<billing_period::Model>()
            .filter(billing_period::Model::KIND.eq("renewal".to_owned()))
            .all()
            .await
            .unwrap();
        assert_eq!(renewals.len(), 1, "{renewals:?}");
        let sent = mails.sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].to, "billing@acme.example");
    })
    .await
    .unwrap();
}

/// Lượng dùng của hạn mức `key` của khách `tenant`, đọc bản đã commit mới nhất.
async fn used_latest(app: &TestApp, tenant: TenantId, key: &str) -> i64 {
    use crate::entity::usage;
    use autoxide_kernel::db::Queries as _;
    autoxide_testkit::all_tenants(app.registry().control())
        .read_latest()
        .find::<usage::Model>()
        .filter(usage::Model::TENANT_ID.eq(crate::service::key(tenant)))
        .filter(usage::Model::LIMIT_KEY.eq(key.to_owned()))
        .one()
        .await
        .unwrap()
        .map_or(0, |row| row.used)
}

/// Chạy worker tới khi hết job (lịch của `plans` và của module thử).
async fn drain(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap();
    for _ in 0..5 {
        if worker.run_once().await.unwrap() == 0 {
            break;
        }
    }
}

/// Lịch trả chỗ giữ quá hạn (`plans.expire_holds`) đọc bản mới nhất: chỗ giữ quá hạn sau khi bản sao đọc ngừng theo kịp
/// vẫn được trả.
#[tokio::test]
async fn tra_cho_giu_doc_ban_moi_nhat_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let demo = super::Demo::default();
        demo.real.store(2, std::sync::atomic::Ordering::SeqCst);
        let app = super::app_with(test, demo).await;
        let acme = super::limited(&app, 10).await;
        let handle = super::handle(&app);
        handle.reserve(acme, &super::ITEMS, 3, "demo.item:lost").await.unwrap();
        handle.reserve(acme, &super::ITEMS, 2, "demo.item:kept").await.unwrap();
        handle.confirm(acme, &super::ITEMS, "demo.item:kept").await.unwrap();
        test.freeze_reads(app.database()).await.unwrap();
        super::sql(&app, "UPDATE plans_reservation SET expires_at = '2000-01-01T00:00:00Z'").await;
        drain(&app).await;
        assert_eq!(used_latest(&app, acme, "demo.items").await, 2);
        let missing = handle.confirm(acme, &super::ITEMS, "demo.item:lost").await.unwrap_err();
        assert_eq!(missing.code(), "limit_hold_missing", "{missing:?}");
    })
    .await
    .unwrap();
}

/// Lịch đối soát (`plans.reconcile_usage`) tìm khách có thuê bao trên bản mới nhất: thuê bao đổi trạng thái sau khi bản
/// sao đọc ngừng theo kịp vẫn được đối soát.
#[tokio::test]
async fn doi_soat_doc_ban_moi_nhat_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let demo = super::Demo::default();
        let real = demo.real.clone();
        let app = super::app_with(test, demo).await;
        let acme = super::limited(&app, 100).await;
        // Bản sao trễ thấy thuê bao đã xoá (không đối soát); bản mới nhất thấy thuê bao đang dùng.
        super::sql(&app, "UPDATE plans_subscription SET status = 'deleted'").await;
        test.freeze_reads(app.database()).await.unwrap();
        super::sql(&app, "UPDATE plans_subscription SET status = 'active'").await;
        real.store(7, std::sync::atomic::Ordering::SeqCst);
        drain(&app).await;
        assert_eq!(used_latest(&app, acme, "demo.items").await, 7);
    })
    .await
    .unwrap();
}

/// Lệnh ghi đã thành công không bao giờ trả 404 vì đọc lại kết quả từ bản sao đọc trễ: tạo gói, thêm giá, gán gói, đổi
/// gói, huỷ cuối kỳ, tiếp tục — mọi phản hồi mang đúng trạng thái vừa ghi dù bản sao ngừng theo kịp từ đầu.
#[tokio::test]
async fn lenh_ghi_tra_ket_qua_vua_ghi_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        test.freeze_reads(app.database()).await.unwrap();
        let basic = priced(&app, "basic", 99_000, 0).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        let assigned = assign_unpaid(&app, &basic, false).await;
        assert_eq!(assigned["data"]["plan_id"], basic.0.as_str(), "{assigned}");
        let body = json!({"plan_id": pro.0, "price_id": pro.1});
        let changed =
            ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
        assert_eq!(changed["data"]["plan_id"], pro.0.as_str(), "{changed}");
        let body = json!({"at_period_end": true});
        let canceled =
            ok(&app, Method::POST, "/plans/subscription/cancel", "owner", Some(body)).await;
        assert_eq!(canceled["data"]["cancel_at_period_end"], true, "{canceled}");
        let resumed = ok(&app, Method::POST, "/plans/subscription/resume", "owner", None).await;
        assert_eq!(resumed["data"]["cancel_at_period_end"], false, "{resumed}");
    })
    .await
    .unwrap();
}

/// Hai lượt nhắc chồng nhau cùng giành một mốc của một kỳ: đúng một lượt giành được (và gửi), mốc ghi một lần.
#[tokio::test]
async fn hai_luot_nhac_dong_thoi_chi_mot_luot_gianh_moc() {
    use crate::entity::billing_period;
    use autoxide_kernel::db::Queries as _;
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        assign_unpaid(&app, &pro, false).await;
        let every = autoxide_testkit::all_tenants(app.registry().control());
        let period =
            every.read_latest().find::<billing_period::Model>().one().await.unwrap().unwrap();
        let claim = crate::lifecycle::reminders::claim_reminder;
        let (first, second) =
            tokio::join!(claim(&every, &period, "overdue"), claim(&every, &period, "overdue"));
        let won = [first.unwrap(), second.unwrap()].into_iter().flatten().count();
        assert_eq!(won, 1);
        let stored = every
            .read_latest()
            .find::<billing_period::Model>()
            .filter(billing_period::Model::ID.eq(period.id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.reminders, r#"["overdue"]"#);
        // Lượt sau đọc lại kỳ: mốc đã có, không giành lại.
        assert!(claim(&every, &stored, "overdue").await.unwrap().is_none());
    })
    .await
    .unwrap();
}

/// Danh sách khách gần chạm hạn mức (lọc danh sách khách của kernel, báo sau đối soát) đọc bản mới nhất: lượng dùng
/// vượt 80% sau khi bản sao đọc ngừng theo kịp vẫn được thấy.
#[tokio::test]
async fn gan_cham_han_muc_doc_ban_moi_nhat_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let app = super::app_with(test, super::Demo::default()).await;
        let acme = super::limited(&app, 10).await;
        super::handle(&app).reserve(acme, &super::ITEMS, 1, "demo.item:one").await.unwrap();
        test.freeze_reads(app.database()).await.unwrap();
        super::sql(&app, "UPDATE plans_usage SET used = 9 WHERE limit_key = 'demo.items'").await;
        let near = super::handle(&app).tenants_near_limit().await.unwrap();
        assert_eq!(near, [acme]);
    })
    .await
    .unwrap();
}
