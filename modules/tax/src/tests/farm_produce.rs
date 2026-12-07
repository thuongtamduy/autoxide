//! Nông sản thô doanh nghiệp bán cho doanh nghiệp (Luật 149/2025/QH15, NĐ 359/2025/NĐ-CP, hiệu lực 01/01/2026):
//! quy tắc `vat.not_declared` của gói `vn` đổi GTGT 5% của nhóm `vat.farm_produce_trade` thành "không kê khai, tính
//! nộp" chỉ khi người bán khấu trừ và người mua được đánh dấu rõ `enterprise`. Căn cứ do AI rà 03/12/2026 trên văn
//! bản gốc (`docs/DECISIONS.md`, mục thuế).

use super::*;

fn body(day: &str, kind: Option<&str>, mode: &str, lines: Vec<Value>) -> Value {
    let mut body = json!({"jurisdiction": "VN", "tax_point": day, "price_mode": mode, "currency": "VND",
                          "lines": lines});
    if let Some(kind) = kind {
        body["buyer_kind"] = json!(kind);
    }
    body
}

fn farm(amount: i64) -> Vec<Value> {
    vec![line("rice", "vat.farm_produce_trade", amount)]
}

#[tokio::test]
async fn nong_san_tho_ban_cho_doanh_nghiep_khong_ke_khai_tu_01_01_2026() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        // Trước 01/01/2026: 5% cho mọi người mua.
        let before = quote(
            &app,
            "ops",
            body("2025-12-31", Some("enterprise"), "exclusive", farm(1_000_000)),
        )
        .await;
        assert_eq!(amount(&before["tax"]), 50_000, "{before}");
        assert_eq!(before["lines"][0]["taxes"][0]["not_declared"], false);
        assert_eq!(before["snapshot"]["rules"], json!([]));
        // Từ 01/01/2026, người mua là doanh nghiệp: thuế 0, đánh dấu không kê khai — không phải miễn, không phải 0%.
        let after = quote(
            &app,
            "ops",
            body("2026-01-01", Some("enterprise"), "exclusive", farm(1_000_000)),
        )
        .await;
        assert_eq!(amount(&after["tax"]), 0, "{after}");
        assert_eq!(amount(&after["gross"]), 1_000_000);
        let component = &after["lines"][0]["taxes"][0];
        assert_eq!(component["tax_kind"], "vat");
        assert_eq!(component["not_declared"], true);
        assert_eq!(component["exempt"], false);
        assert_eq!(component["rate_percent"], "0");
        assert_eq!(after["totals"][0]["not_declared"], true);
        assert_eq!(amount(&after["totals"][0]["base"]), 1_000_000);
        assert_eq!(after["invoice_type"], "vat_invoice");
        assert_eq!(after["snapshot"]["buyer_kind"], "enterprise");
        assert_eq!(after["snapshot"]["rates"][0]["not_declared"], true);
        let rule = &after["snapshot"]["rules"][0];
        assert_eq!(rule["code"], "vat.not_declared");
        assert!(rule["legal_basis"].as_str().unwrap().contains("149/2025"), "{rule}");
        // Người mua không rõ là doanh nghiệp (`business`, mặc định, người tiêu dùng): vẫn 5%.
        for kind in [Some("business"), Some("consumer"), None] {
            let quoted =
                quote(&app, "ops", body("2026-01-01", kind, "exclusive", farm(1_000_000))).await;
            assert_eq!(amount(&quoted["tax"]), 50_000, "{kind:?}: {quoted}");
            assert_eq!(quoted["lines"][0]["taxes"][0]["not_declared"], false);
            assert_eq!(quoted["snapshot"]["rules"], json!([]));
        }
        // Giá đã gồm thuế: không tách thuế nào, giá chưa thuế bằng giá.
        let inclusive = quote(
            &app,
            "ops",
            body("2026-06-30", Some("enterprise"), "inclusive", farm(1_050_000)),
        )
        .await;
        assert_eq!(amount(&inclusive["net"]), 1_050_000, "{inclusive}");
        assert_eq!(amount(&inclusive["tax"]), 0);
        // Chứng từ trộn: chỉ dòng nông sản không kê khai; tổng theo thuế suất tách riêng hai trạng thái.
        let mixed = quote(
            &app,
            "ops",
            body(
                "2026-03-01",
                Some("enterprise"),
                "exclusive",
                vec![
                    line("rice", "vat.farm_produce_trade", 1_000_000),
                    line("fish", "vat.reduced_5", 1_000_000),
                    line("salt", "vat.farm_produce_trade", 500_000),
                ],
            ),
        )
        .await;
        assert_eq!(amount(&mixed["tax"]), 50_000, "{mixed}");
        let totals = mixed["totals"].as_array().unwrap();
        assert_eq!(totals.len(), 2, "{mixed}");
        let declared = totals.iter().find(|total| total["not_declared"] == false).unwrap();
        let skipped = totals.iter().find(|total| total["not_declared"] == true).unwrap();
        assert_eq!(
            (declared["rate_percent"].as_str(), amount(&declared["amount"])),
            (Some("5"), 50_000)
        );
        assert_eq!((amount(&skipped["base"]), amount(&skipped["amount"])), (1_500_000, 0));
        // Hai dòng cùng chịu một quy tắc: ảnh chụp ghi quy tắc một lần.
        assert_eq!(mixed["snapshot"]["rules"].as_array().unwrap().len(), 1, "{mixed}");
    })
    .await
    .unwrap();
}

/// Ngoại lệ chỉ cho người bán khấu trừ: người bán trực tiếp / hộ kinh doanh không có dòng GTGT nào trên hoá đơn bán hàng
/// (GTGT trên doanh thu), nên quy tắc không đổi gì; người bán miễn thuế không có thuế nào.
#[tokio::test]
async fn ngoai_le_chi_cho_nguoi_ban_khau_tru() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let uri = format!("/profiles/{}", tree.store.as_uuid());
        for regime in ["vat_direct", "household", "exempt"] {
            let profile = json!({"jurisdiction": "VN", "regime": regime});
            let (status, saved) = call(&app, "PUT", &uri, "ops", Some(profile)).await;
            assert_eq!(status, StatusCode::OK, "{saved}");
            let mut request = body("2026-01-01", Some("enterprise"), "exclusive", farm(1_000_000));
            request["seller_org_id"] = json!(tree.store.as_uuid());
            let quoted = quote(&app, "ops", request).await;
            assert_eq!(quoted["regime"], regime);
            assert_eq!(quoted["lines"][0]["taxes"], json!([]), "{regime}: {quoted}");
            assert_eq!(quoted["snapshot"]["rules"], json!([]), "{regime}");
        }
        let profile =
            json!({"jurisdiction": "VN", "regime": "vat_credit", "tax_code": "0101234567"});
        let (status, saved) = call(&app, "PUT", &uri, "ops", Some(profile)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let mut request = body("2026-01-01", Some("enterprise"), "exclusive", farm(1_000_000));
        request["seller_org_id"] = json!(tree.store.as_uuid());
        let quoted = quote(&app, "ops", request).await;
        assert_eq!(quoted["lines"][0]["taxes"][0]["not_declared"], true, "{quoted}");
    })
    .await
    .unwrap();
}

/// Qua hợp đồng Rust (`dyn TaxEngine`), như `orders` và `invoices` gọi.
#[tokio::test]
async fn hop_dong_rust_nhan_loai_nguoi_mua() {
    use crate::api::{BuyerKind, PriceMode, TaxQuoteRequest, TaxableLine};
    use autoxide_kernel::money::{Currency, Money};
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let engine = app.api::<dyn crate::api::TaxEngine>().unwrap();
        let tenant = app.default_tenant();
        let request = |kind| {
            TaxQuoteRequest::new(
                "VN",
                Date::new(2026, 1, 1).unwrap(),
                tree.store,
                PriceMode::Exclusive,
                Currency::VND,
                vec![TaxableLine::new(
                    "a",
                    "vat.farm_produce_trade",
                    Money::new(200_000, Currency::VND),
                )],
            )
            .buyer(kind)
        };
        let enterprise = engine.quote(&tenant, request(BuyerKind::Enterprise)).await.unwrap();
        assert!(enterprise.lines[0].taxes[0].not_declared);
        assert!(enterprise.tax.is_zero());
        let business = engine.quote(&tenant, request(BuyerKind::Business)).await.unwrap();
        assert_eq!(business.tax.minor(), 10_000);
    })
    .await
    .unwrap();
}
