//! Danh sách dữ liệu luật (`/categories`, `/rates`, `/withholding-rates`, `/rules`): lọc theo vùng thuế và theo
//! ngày hiệu lực (nửa mở: ngày hết hiệu lực không còn tính), số tiền theo đơn vị và ngưỡng hiện ra; service tự kiểm
//! `tax.read` dù lớp permission của kernel không chạy. Chỉ khẳng định hành vi đang có.

use super::*;

/// Gói thứ hai, vùng `ZZ`: một thuế theo đơn vị, một khấu trừ thay có ngưỡng, một quy tắc.
fn zz_pack() -> Value {
    json!({
        "code": "zz", "version": 1, "checked_on": "2026-01-01", "source_note": "test",
        "jurisdictions": [{"code": "ZZ", "name": "Zed", "default_currency": "VND"}],
        "categories": [{"jurisdiction": "ZZ", "code": "env.bag", "name_en": "Bag", "name_vi": "Túi",
                        "tax_kind": "env"}],
        "rates": [{"jurisdiction": "ZZ", "category_code": "env.bag", "tax_kind": "env", "basis": "per_unit",
                   "rate_percent": "0", "per_unit": {"amount": "500", "currency": "VND"}, "stage": 0,
                   "effective_from": "2026-01-01", "effective_to": null, "legal_basis": "test"}],
        "withholding_rates": [{"jurisdiction": "ZZ", "payer_kind": "marketplace", "payee_regime": "household",
                               "business_line": "goods", "tax_kind": "vat", "rate_percent": "1",
                               "threshold": {"amount": "1000000", "currency": "VND"},
                               "effective_from": "2026-01-01", "effective_to": null, "legal_basis": "test"}],
        "rules": [{"jurisdiction": "ZZ", "code": "tax_date.time_zone", "value": {"time_zone": "UTC"},
                   "effective_from": "2026-01-01", "effective_to": null, "legal_basis": "test"}],
    })
}

async fn list(app: &TestApp, path: &str) -> Vec<Value> {
    let (status, body) = call(app, "GET", path, "ops", None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body["data"].as_array().unwrap().clone()
}

fn jurisdictions(rows: &[Value]) -> Vec<&str> {
    let found: std::collections::BTreeSet<&str> =
        rows.iter().map(|row| row["jurisdiction"].as_str().unwrap()).collect();
    found.into_iter().collect()
}

#[tokio::test]
async fn danh_sach_loc_theo_vung_thue() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (status, body) =
            call(&app, "POST", "/packs", "ops", Some(json!({"pack": zz_pack()}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for path in ["/categories", "/rates", "/withholding-rates", "/rules"] {
            let all = list(&app, &format!("{path}?limit=200")).await;
            assert_eq!(jurisdictions(&all), ["VN", "ZZ"], "{path}");
            let zz = list(&app, &format!("{path}?jurisdiction=ZZ&limit=200")).await;
            assert_eq!(jurisdictions(&zz), ["ZZ"], "{path}");
            let vn = list(&app, &format!("{path}?jurisdiction=VN&limit=200")).await;
            assert_eq!(jurisdictions(&vn), ["VN"], "{path}");
            assert!(list(&app, &format!("{path}?jurisdiction=QQ")).await.is_empty(), "{path}");
        }
        // Số tiền theo đơn vị của thuế suất và ngưỡng của khấu trừ thay.
        let rates = list(&app, "/rates?jurisdiction=ZZ").await;
        assert_eq!(rates[0]["per_unit"], json!({"amount": "500", "currency": "VND"}));
        let vn_rates = list(&app, "/rates?jurisdiction=VN&limit=200").await;
        assert!(vn_rates.iter().all(|rate| rate["per_unit"].is_null()));
        let withholding = list(&app, "/withholding-rates?jurisdiction=ZZ").await;
        assert_eq!(withholding[0]["threshold"], json!({"amount": "1000000", "currency": "VND"}));
    })
    .await
    .unwrap();
}

/// Hiệu lực nửa mở: thuế suất 8% hết hiệu lực ngày 01/01/2027 không còn tính ngày đó.
#[tokio::test]
async fn danh_sach_theo_ngay_hieu_luc_nua_mo() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let rates = |on: &'static str| {
            let app = &app;
            async move {
                list(app, &format!("/rates?category=vat.standard_reducible&on={on}"))
                    .await
                    .iter()
                    .map(|rate| rate["rate_percent"].as_str().unwrap().to_owned())
                    .collect::<Vec<String>>()
            }
        };
        assert_eq!(rates("2026-12-31").await, ["8"]);
        assert_eq!(rates("2027-01-01").await, ["10"]);
        assert!(rates("2025-06-30").await.is_empty());
    })
    .await
    .unwrap();
}

/// Không có lớp permission của kernel (module khác gọi thẳng router, hay lớp bị tắt): service vẫn đòi `tax.read`.
#[tokio::test]
async fn service_tu_kiem_quyen_doc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .without_permission_gate()
            .user("ops", 1, &["tax.read"])
            .user("nobody", 2, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for path in ["/jurisdictions", "/categories", "/rates", "/withholding-rates", "/rules"] {
            let (status, body) = call(&app, "GET", path, "nobody", None).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("permission_denied")),
                "{path}"
            );
            let (status, _) = call(&app, "GET", path, "ops", None).await;
            assert_eq!(status, StatusCode::OK, "{path}");
        }
    })
    .await
    .unwrap();
}
