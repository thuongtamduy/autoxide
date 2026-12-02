//! Tiền bù khi nâng gói giữa hai giá khác chu kỳ (tháng ↔ năm), đổi nhiều lần trong một kỳ, giá khác
//! tiền tệ. Kỳ đầu lập lúc gán gói (bây giờ), nên số tiền chỉ biết trong một khoảng: độ dài tháng
//! theo lịch là 28–31 ngày, năm 365–366 ngày. Số chính xác từng trường hợp ở test đơn vị của
//! `lifecycle.rs`. Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::lifecycle::{Outbox, app, assign, call, ok};

/// Gói `code` có một giá `amount` `currency` mỗi `interval` (`month` / `year`).
async fn plan_every(
    app: &autoxide_testkit::TestApp,
    code: &str,
    amount: i64,
    interval: &str,
    currency: &str,
) -> (String, Option<String>) {
    let body = json!({"code": code, "name": code, "status": "active", "trial_days": 0, "grace_days": 7, "suspend_days": 30, "retention_days": 90});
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
