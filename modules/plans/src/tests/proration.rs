//! Tiền bù khi nâng gói giữa hai giá khác chu kỳ (tháng ↔ năm), đổi nhiều lần trong một kỳ, giá khác
//! tiền tệ. Kỳ đầu lập lúc gán gói (bây giờ), nên số tiền chỉ biết trong một khoảng: độ dài tháng
//! theo lịch là 28–31 ngày, năm 365–366 ngày. Số chính xác từng trường hợp ở test đơn vị của
//! `lifecycle.rs`. Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::lifecycle::{Outbox, app, assign, call, ok, sql, tick};

/// Gói `code` có một giá `amount` `currency` mỗi `interval` (`month` / `year`).
async fn plan_every(
    app: &autoxide_testkit::TestApp,
    code: &str,
    amount: i64,
    interval: &str,
    currency: &str,
) -> (String, Option<String>) {
    let body = json!({"code": code, "name": code, "status": "active", "trial_days": 0, "grace_days": 7, "suspend_days": 30, "retention_days": 90, "renewal_lead_days": 7});
    let plan = ok(app, Method::POST, "/plans/plans", "ops", Some(body)).await;
    let id = plan["data"]["id"].as_str().unwrap().to_owned();
    let price = json!({"kind": "recurring", "interval": interval, "amount": {"amount": amount.to_string(), "currency": currency}});
    let plan =
        ok(app, Method::POST, &format!("/plans/plans/{id}/prices"), "ops", Some(price)).await;
    let price_id = plan["data"]["prices"][0]["id"].as_str().unwrap().to_owned();
    (id, Some(price_id))
}

/// Đổi sang gói `to`; trả các khoản tiền bù đã lập, theo thứ tự lập.
async fn change(app: &autoxide_testkit::TestApp, to: &(String, Option<String>)) -> Vec<i64> {
    let body = json!({"plan_id": to.0, "price_id": to.1});
    ok(app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
    prorations(app).await
}

async fn prorations(app: &autoxide_testkit::TestApp) -> Vec<i64> {
    let periods = ok(app, Method::GET, "/plans/billing-periods?order=asc", "owner", None).await;
    periods["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|period| period["kind"] == "proration")
        .map(|period: &Value| period["amount"]["amount"].as_str().unwrap().parse().unwrap())
        .collect()
}

#[tokio::test]
async fn thang_len_nam_quy_cung_thoi_gian() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let monthly = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let yearly = plan_every(&app, "max_year", 2_400_000, "year", "VND").await;
        assign(&app, &monthly, false).await;
        // Đầu kỳ tháng: 2 400 000 × (28…31 ngày / 365…366 ngày) − 100 000, không phải 2 300 000.
        let charged = change(&app, &yearly).await;
        assert_eq!(charged.len(), 1, "{charged:?}");
        assert!((83_606..=103_836).contains(&charged[0]), "{charged:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nam_xuong_thang_dat_hon_thu_phan_con_lai_va_doi_nhieu_lan() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let yearly = plan_every(&app, "pro_year", 1_200_000, "year", "VND").await;
        let monthly = plan_every(&app, "max", 150_000, "month", "VND").await;
        let top = plan_every(&app, "top", 200_000, "month", "VND").await;
        assign(&app, &yearly, false).await;
        // Còn gần trọn năm (365…366 ngày): mỗi ngày theo giá tháng 150 000 / 28…31 ngày trừ giá năm
        // 1 200 000 / 365…366 ngày — không phải 0 (giá thô 150 000 < 1 200 000).
        let charged = change(&app, &monthly).await;
        assert_eq!(charged.len(), 1, "{charged:?}");
        assert!((565_000..=757_000).contains(&charged[0]), "{charged:?}");
        // Đổi tiếp trong cùng kỳ năm: chênh 50 000 mỗi tháng cho phần còn lại của kỳ năm, không phải
        // 50 000 × còn lại / cả năm.
        let charged = change(&app, &top).await;
        assert_eq!(charged.len(), 2, "{charged:?}");
        assert!((588_000..=654_000).contains(&charged[1]), "{charged:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_sang_gia_khac_tien_te_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let vnd = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let usd = plan_every(&app, "max_usd", 2_000, "month", "USD").await;
        assign(&app, &vnd, false).await;
        let body = json!({"plan_id": usd.0, "price_id": usd.1});
        let (status, problem) =
            call(&app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.currency_mismatch")),
            "{problem}"
        );
        // Không đổi gì: vẫn gói cũ, không kỳ tiền bù.
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["plan_id"], json!(vnd.0));
        assert!(prorations(&app).await.is_empty());
    })
    .await
    .unwrap();
}

async fn renewals(app: &autoxide_testkit::TestApp) -> Vec<Value> {
    let periods = ok(app, Method::GET, "/plans/billing-periods?order=asc", "owner", None).await;
    periods["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|period| period["kind"] == "renewal")
        .cloned()
        .collect()
}

/// Kỳ gia hạn lập sẵn (trước hạn `renewal_lead_days`) theo giá cũ, rồi khách đổi gói: kỳ còn mở thì huỷ và lập lại
/// theo giá mới; đã trả thì không đổi giá kỳ đó được; tới hạn, gia hạn theo kỳ đã trả của giá mới.
#[tokio::test]
async fn doi_goi_sau_khi_ky_gia_han_da_lap_thi_lap_lai_theo_gia_moi() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let monthly = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let yearly = plan_every(&app, "max_year", 2_400_000, "year", "VND").await;
        assign(&app, &monthly, false).await;
        let soon = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(72);
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = '{soon:?}'")).await;
        tick(&app).await;
        let before = renewals(&app).await;
        assert_eq!(before.len(), 1, "{before:?}");
        assert_eq!((before[0]["status"].as_str(), before[0]["amount"]["amount"].as_str()), (Some("open"), Some("100000")));

        // Nâng lên giá năm: kỳ gia hạn cũ huỷ, kỳ mới theo giá năm (không phải 100 000 cho cả năm).
        change(&app, &yearly).await;
        let after = renewals(&app).await;
        assert_eq!(after.len(), 2, "{after:?}");
        assert_eq!(after[0]["status"], "void");
        assert_eq!(
            (after[1]["status"].as_str(), after[1]["amount"]["amount"].as_str()),
            (Some("open"), Some("2400000"))
        );
        // Gọi lại cùng lệnh: không lập thêm.
        change(&app, &yearly).await;
        assert_eq!(renewals(&app).await.len(), 2);

        // Trả kỳ gia hạn mới, rồi hạ gói: kỳ kế đã trả theo giá năm — từ chối, không đổi gì.
        let id = after[1]["id"].as_str().unwrap();
        let body = json!({"provider_reference": "VCB-1"});
        ok(&app, Method::POST, &format!("/plans/billing-periods/{id}/mark-paid"), "ops", Some(body)).await;
        let body = json!({"plan_id": monthly.0, "price_id": monthly.1});
        let (status, problem) =
            call(&app, Method::POST, "/plans/subscription/change", "owner", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.renewal_already_paid")),
            "{problem}"
        );
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["scheduled_plan_id"], Value::Null);

        // Tới hạn: gia hạn bằng kỳ đã trả, theo giá năm.
        sql(&app, "UPDATE plans_subscription SET current_period_end = '2000-01-01T00:00:00Z'").await;
        sql(&app, "UPDATE plans_billing_period SET period_start = '2000-01-01T00:00:00Z', period_end = '2001-01-01T00:00:00Z' WHERE kind = 'renewal'").await;
        tick(&app).await;
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(
            (sub["data"]["status"].as_str(), sub["data"]["price_id"].clone()),
            (Some("active"), json!(yearly.1))
        );
        assert_eq!(sub["data"]["current_period_end"].as_str().map(|end| &end[..4]), Some("2001"), "{sub}");
    })
    .await
    .unwrap();
}

/// Hạ xuống gói miễn phí (kỳ gia hạn lập sẵn bị huỷ, không lập lại) rồi đổi lại gói có giá: vẫn có kỳ gia hạn để
/// trả — không kẹt `past_due` mà không còn gì để trả.
#[tokio::test]
async fn doi_qua_goi_mien_phi_roi_ve_van_co_ky_gia_han() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let monthly = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let body = json!({"code": "free", "name": "free", "status": "active", "trial_days": 0, "grace_days": 7, "suspend_days": 30, "retention_days": 90});
        let free = ok(&app, Method::POST, "/plans/plans", "ops", Some(body)).await;
        let free = (free["data"]["id"].as_str().unwrap().to_owned(), None);
        assign(&app, &monthly, false).await;
        let soon = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(72);
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = '{soon:?}'")).await;
        tick(&app).await;
        change(&app, &free).await;
        let after = renewals(&app).await;
        let statuses: Vec<_> = after.iter().map(|p| p["status"].as_str().unwrap()).collect();
        assert_eq!(statuses, ["void"]);
        change(&app, &monthly).await;
        tick(&app).await;
        let open: Vec<_> = renewals(&app)
            .await
            .into_iter()
            .filter(|p| p["status"] == "open")
            .map(|p| p["amount"]["amount"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(open, ["100000"]);
    })
    .await
    .unwrap();
}

/// Trả kỳ tiền bù sau khi kỳ đã hết: không được nguyên một kỳ mới — gia hạn vẫn đòi kỳ `renewal` đúng giá.
#[tokio::test]
async fn tra_ky_bu_sau_khi_het_ky_khong_duoc_ky_moi() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let pro = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let max = plan_every(&app, "max", 300_000, "month", "VND").await;
        assign(&app, &pro, false).await;
        change(&app, &max).await;
        let periods = ok(&app, Method::GET, "/plans/billing-periods", "owner", None).await;
        let proration = periods["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == "proration")
            .unwrap()
            .clone();
        tick(&app).await;
        sql(&app, "UPDATE plans_subscription SET current_period_end = '2000-01-01T00:00:00Z'")
            .await;
        let id = proration["id"].as_str().unwrap();
        let body = json!({"provider_reference": "VCB-2"});
        let path = format!("/plans/billing-periods/{id}/mark-paid");
        ok(&app, Method::POST, &path, "ops", Some(body)).await;
        // Còn nợ gia hạn: vẫn quá hạn (không ân hạn lại), giữ mốc, và có kỳ `renewal` đúng giá để trả.
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        let end = sub["data"]["current_period_end"].as_str().map(|end| &end[..4]);
        assert_eq!(
            (sub["data"]["status"].as_str(), end),
            (Some("past_due"), Some("2000")),
            "{sub}"
        );
        let open: Vec<_> =
            renewals(&app).await.into_iter().filter(|p| p["status"] == "open").collect();
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["amount"]["amount"], "300000");
        // Trả kỳ gia hạn: đúng khoảng đã mua.
        let id = open[0]["id"].as_str().unwrap();
        let body = json!({"provider_reference": "VCB-3"});
        let path = format!("/plans/billing-periods/{id}/mark-paid");
        ok(&app, Method::POST, &path, "ops", Some(body)).await;
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["status"], "active", "{sub}");
    })
    .await
    .unwrap();
}

/// Nhà vận hành gán giá khác cho thuê bao đã có: kỳ gia hạn lập sẵn theo giá cũ được lập lại; giá khác tiền tệ bị
/// từ chối.
#[tokio::test]
async fn nha_van_hanh_gan_gia_moi_lap_lai_ky_gia_han() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let monthly = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let yearly = plan_every(&app, "max_year", 2_400_000, "year", "VND").await;
        let usd = plan_every(&app, "max_usd", 2_000, "month", "USD").await;
        assign(&app, &monthly, false).await;
        let soon = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(72);
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = '{soon:?}'")).await;
        tick(&app).await;
        assign(&app, &yearly, false).await;
        let after = renewals(&app).await;
        let rows: Vec<_> = after
            .iter()
            .map(|p| (p["status"].as_str().unwrap(), p["amount"]["amount"].as_str().unwrap()))
            .collect();
        assert_eq!(rows, [("void", "100000"), ("open", "2400000")]);
        let tenant = app.tenant("acme").await.unwrap().id();
        let body = json!({"plan_id": usd.0, "price_id": usd.1, "trial": false});
        let path = format!("/plans/tenants/{tenant}/subscription");
        let (status, problem) = call(&app, Method::PUT, &path, "ops", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.currency_mismatch")),
            "{problem}"
        );
    })
    .await
    .unwrap();
}

/// Khách đổi gói đúng lúc job lập kỳ gia hạn: luôn đúng một kỳ gia hạn chưa huỷ, theo giá áp cho kỳ kế.
#[tokio::test]
async fn doi_goi_dong_thoi_voi_lap_ky_gia_han() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let monthly = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let yearly = plan_every(&app, "max_year", 2_400_000, "year", "VND").await;
        assign(&app, &monthly, false).await;
        let soon = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(72);
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = '{soon:?}'")).await;
        let body = json!({"plan_id": yearly.0, "price_id": yearly.1});
        let path = "/plans/subscription/change";
        let (_, changed) =
            tokio::join!(tick(&app), ok(&app, Method::POST, path, "owner", Some(body)));
        assert_eq!(changed["data"]["price_id"], json!(yearly.1));
        // Không bao giờ có kỳ gia hạn chưa huỷ theo giá cũ.
        let stale = renewals(&app)
            .await
            .into_iter()
            .any(|p| p["status"] != "void" && p["amount"]["amount"] != "2400000");
        assert!(!stale);
        // Trả kỳ bù (thuê bao quá hạn vì nó thì job không lập kỳ gia hạn), rồi chạy job.
        let all = periods(&app).await;
        if let Some(proration) =
            all.iter().find(|p| p["kind"] == "proration" && p["status"] == "open")
        {
            pay(&app, proration["id"].as_str().unwrap(), "P").await;
        }
        tick(&app).await;
        let live: Vec<_> = renewals(&app)
            .await
            .into_iter()
            .filter(|p| p["status"] != "void")
            .map(|p| p["amount"]["amount"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(live, ["2400000"]);
    })
    .await
    .unwrap();
}

async fn periods(app: &autoxide_testkit::TestApp) -> Vec<Value> {
    let periods = ok(app, Method::GET, "/plans/billing-periods?order=asc", "owner", None).await;
    periods["data"].as_array().unwrap().clone()
}

async fn pay(app: &autoxide_testkit::TestApp, id: &str, reference: &str) {
    let body = json!({"provider_reference": reference});
    let path = format!("/plans/billing-periods/{id}/mark-paid");
    ok(app, Method::POST, &path, "ops", Some(body)).await;
}

/// Trả kỳ gia hạn trước rồi mới trả kỳ bù khi kỳ đang chạy đã hết: không kẹt `past_due` — gia hạn bằng kỳ đã trả.
#[tokio::test]
async fn tra_gia_han_truoc_roi_tra_ky_bu_thi_gia_han() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let pro = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let max = plan_every(&app, "max", 300_000, "month", "VND").await;
        assign(&app, &pro, false).await;
        let soon = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(72);
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = '{soon:?}'")).await;
        tick(&app).await;
        change(&app, &max).await;
        tick(&app).await;
        let all = periods(&app).await;
        let open = |kind: &str| {
            all.iter().find(|p| p["kind"] == kind && p["status"] == "open").unwrap().clone()
        };
        let (renewal, proration) = (open("renewal"), open("proration"));
        pay(&app, renewal["id"].as_str().unwrap(), "R").await;
        // Kỳ đang chạy hết (giả thời gian): dời cả mốc thuê bao và đầu kỳ gia hạn đã trả.
        let past = autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(1);
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = '{past:?}'")).await;
        sql(&app, &format!("UPDATE plans_billing_period SET period_start = '{past:?}' WHERE kind = 'renewal' AND status = 'paid'")).await;
        pay(&app, proration["id"].as_str().unwrap(), "P").await;
        tick(&app).await;
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["status"], "active", "{sub}");
        assert_eq!(sub["data"]["price_id"], json!(max.1));
        assert_eq!(
            sub["data"]["current_period_end"].as_str().map(|end| &end[..10]),
            renewal["period_end"].as_str().map(|end| &end[..10]),
            "{sub} {renewal}"
        );
    })
    .await
    .unwrap();
}

/// Hẹn hạ gói, kỳ bù quá hạn, kỳ đang chạy hết: trả kỳ bù rồi trả kỳ gia hạn (giá gói hẹn) thì dùng gói hẹn.
#[tokio::test]
async fn ha_goi_hen_ap_khi_tra_gia_han_sau_ky_bu() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let pro = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let max = plan_every(&app, "max", 300_000, "month", "VND").await;
        assign(&app, &pro, false).await;
        change(&app, &max).await;
        change(&app, &pro).await;
        tick(&app).await;
        let past = autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(1);
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = '{past:?}'")).await;
        let all = periods(&app).await;
        let proration = all.iter().find(|p| p["kind"] == "proration").unwrap();
        let changed = || super::store::events(&app, "plans.subscription_plan_changed");
        let before = changed().await;
        pay(&app, proration["id"].as_str().unwrap(), "P").await;
        assert_eq!(changed().await, before + 1, "đổi gói khi trả kỳ bù có event");
        let all = periods(&app).await;
        let renewal = all.iter().find(|p| p["kind"] == "renewal" && p["status"] == "open").unwrap();
        assert_eq!(renewal["amount"]["amount"], "100000");
        pay(&app, renewal["id"].as_str().unwrap(), "R").await;
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(
            (sub["data"]["status"].as_str(), sub["data"]["plan_id"].clone()),
            (Some("active"), json!(pro.0)),
            "{sub}"
        );
        assert_eq!(sub["data"]["scheduled_plan_id"], Value::Null);
    })
    .await
    .unwrap();
}

/// Hẹn huỷ cuối kỳ rồi trả kỳ bù sau khi kỳ đã hết: không lập kỳ gia hạn, bước vòng đời kế huỷ như hẹn.
#[tokio::test]
async fn hen_huy_cuoi_ky_tra_ky_bu_khong_lap_gia_han() {
    TestDatabase::run(async |test| {
        let app = app(test, &Arc::new(Outbox::default())).await;
        let pro = plan_every(&app, "pro", 100_000, "month", "VND").await;
        let max = plan_every(&app, "max", 300_000, "month", "VND").await;
        assign(&app, &pro, false).await;
        change(&app, &max).await;
        tick(&app).await;
        let body = json!({"at_period_end": true});
        ok(&app, Method::POST, "/plans/subscription/cancel", "owner", Some(body)).await;
        sql(&app, "UPDATE plans_subscription SET current_period_end = '2000-01-01T00:00:00Z'")
            .await;
        let all = periods(&app).await;
        let proration = all.iter().find(|p| p["kind"] == "proration").unwrap();
        pay(&app, proration["id"].as_str().unwrap(), "P").await;
        assert!(renewals(&app).await.is_empty());
        tick(&app).await;
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["status"], "canceled", "{sub}");
    })
    .await
    .unwrap();
}
