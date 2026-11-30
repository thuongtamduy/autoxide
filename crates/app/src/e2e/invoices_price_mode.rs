//! Chế độ giá theo từng dòng và thuế cố định của dòng (D-20261130-invoice-line-price-mode) qua REST, cả SQLite và
//! Postgres: một chứng từ trộn dòng giá chưa thuế và gồm thuế; thuế cố định được giữ khi lệch số engine tính không quá
//! một đồng, lệch hơn thì dùng số engine; đổi chế độ của chứng từ chỉ đổi dòng không tự đặt; đầu vào sai báo một lần.

use autoxide_testkit::TestDatabase;
use axum::http::StatusCode;
use serde_json::{Value, json};

use super::invoices::{Setup, call, series, setup};

fn line(price: i64, extra: Value) -> Value {
    let mut line = json!({"description": "Item", "kind": "goods", "quantity": "1",
        "unit_price": {"amount": price.to_string(), "currency": "VND"}, "tax_category": "vat.standard"});
    if let (Some(line), Some(extra)) = (line.as_object_mut(), extra.as_object()) {
        line.extend(extra.clone());
    }
    line
}

fn vnd(minor: i64) -> Value {
    json!({"amount": minor.to_string(), "currency": "VND"})
}

fn amount(value: &Value) -> i64 {
    value["amount"].as_str().unwrap().parse().unwrap()
}

/// GTGT 10%. A: 100.000 chưa thuế (theo chứng từ). B: 110.000 gồm thuế (dòng tự đặt). C, D: phí giao 30.000 gồm thuế,
/// thuế cố định 2.728 (engine tính 2.727 hay 2.728 — giữ) và 2.000 (lệch xa — dùng số engine).
#[tokio::test]
async fn tron_hai_che_do_gia_va_thue_co_dinh() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let body = json!({"kind": "vat_invoice", "currency": "VND", "reference": "M-1",
            "buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0101234567"},
            "lines": [
                line(100_000, json!({})),
                line(110_000, json!({"prices_include_tax": true})),
                line(30_000, json!({"kind": "service", "prices_include_tax": true, "fixed_tax": vnd(2_728)})),
                line(30_000, json!({"kind": "service", "prices_include_tax": true, "fixed_tax": vnd(2_000)})),
            ]});
        let (status, created) = call(&app, "POST", "/documents", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let document = &created["data"];
        assert_eq!(document["prices_include_tax"], false);
        let lines = document["lines"].as_array().unwrap();
        let taxes: Vec<(i64, i64, i64)> = lines
            .iter()
            .map(|line| (amount(&line["net"]), amount(&line["tax"]), amount(&line["total"])))
            .collect();
        assert_eq!(taxes[0], (100_000, 10_000, 110_000), "{document}");
        assert_eq!(taxes[1], (100_000, 10_000, 110_000), "{document}");
        assert_eq!(taxes[2], (27_272, 2_728, 30_000), "{document}");
        assert!([2_727, 2_728].contains(&taxes[3].1), "{document}");
        assert_eq!(taxes[3].2, 30_000, "{document}");
        assert_eq!(lines[0]["prices_include_tax"], Value::Null);
        assert_eq!(lines[1]["prices_include_tax"], true);
        assert_eq!(amount(&lines[3]["fixed_tax"]), 2_000);
        // Tổng chứng từ = tổng các dòng.
        assert_eq!(amount(&document["total"]), 280_000, "{document}");
        assert_eq!(amount(&document["tax"]), taxes.iter().map(|line| line.1).sum::<i64>());
        assert_eq!(amount(&document["subtotal"]), taxes.iter().map(|line| line.0).sum::<i64>());

        // Chứng từ chuyển sang giá gồm thuế: dòng A (không tự đặt) đổi theo, B, C, D giữ chế độ và thuế cố định.
        let id = document["id"].as_str().unwrap();
        let (status, patched) =
            call(&app, "PATCH", &format!("/documents/{id}"), Some(json!({"prices_include_tax": true}))).await;
        assert_eq!(status, StatusCode::OK, "{patched}");
        let lines = patched["data"]["lines"].as_array().unwrap();
        assert_eq!((amount(&lines[0]["tax"]), amount(&lines[0]["total"])), (9_091, 100_000), "{patched}");
        assert_eq!(lines[0]["prices_include_tax"], Value::Null);
        assert_eq!(amount(&lines[1]["total"]), 110_000);
        assert_eq!(amount(&lines[2]["tax"]), 2_728);
        assert_eq!(amount(&patched["data"]["total"]), 270_000, "{patched}");

        // Lập: số giữ nguyên.
        series(&app, "vat_invoice", "1C26TAA", None).await;
        let (status, issued) = call(&app, "POST", &format!("/documents/{id}/issue"), None).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(amount(&issued["data"]["total"]), 270_000, "{issued}");
        assert_eq!(amount(&issued["data"]["lines"][2]["tax"]), 2_728, "{issued}");
    })
    .await
    .unwrap();
}

/// Thuế cố định sai chỗ: trên dòng ghi chú, vượt số tiền dòng giá gồm thuế, âm — mọi lỗi báo một lần (D-083); trên
/// chứng từ không phải chứng từ bán: lỗi.
#[tokio::test]
async fn thue_co_dinh_sai_cho_bao_loi() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let body = json!({"kind": "vat_invoice", "currency": "VND", "reference": "B-1",
        "buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0101234567"},
        "lines": [
            {"kind": "note", "description": "Note", "fixed_tax": vnd(10)},
            line(30_000, json!({"prices_include_tax": true, "fixed_tax": vnd(30_001)})),
            line(30_000, json!({"fixed_tax": vnd(-1)})),
            line(30_000, json!({"fixed_tax": {"amount": "10", "currency": "USD"}})),
        ]});
        let (status, refused) = call(&app, "POST", "/documents", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        let mut fields: Vec<&str> = refused["errors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|error| error["field"].as_str())
            .collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "lines[0].fixed_tax",
                "lines[1].fixed_tax",
                "lines[2].fixed_tax",
                "lines[3].fixed_tax"
            ],
            "{refused}"
        );

        let body = json!({"kind": "delivery_note", "currency": "VND", "reference": "B-2",
            "buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0101234567"},
            "lines": [line(30_000, json!({"fixed_tax": vnd(100)}))]});
        let (status, refused) = call(&app, "POST", "/documents", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert!(
            refused["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|error| error["field"] == "lines[0].fixed_tax"),
            "{refused}"
        );
    })
    .await
    .unwrap();
}
