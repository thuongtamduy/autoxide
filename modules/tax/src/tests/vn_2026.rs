//! Gói `vn` bản 5 (LG-7b): khấu trừ thay của sàn đổi căn cứ từ NĐ 117/2025 sang NĐ 252/2026 ngày 01/7/2026, ngưỡng
//! hộ kinh doanh 1 tỷ đ (NĐ 141/2026 sửa NĐ 68/2026). Kiểm engine ở ngày trước / sau mỗi mốc hiệu lực.
//! Căn cứ do AI rà, cần đối chiếu văn bản gốc / người có chuyên môn pháp lý (`docs/DECISIONS.md`, mục thuế).

use super::*;

/// Một lần khấu trừ thay của sàn cho hộ kinh doanh: (loại thuế, số tiền) theo thứ tự loại thuế, và căn cứ đã dùng.
async fn withheld(
    app: &TestApp,
    on: &str,
    line: &str,
    revenue: i64,
) -> (Vec<(String, i64)>, String) {
    let body = json!({"jurisdiction": "VN", "on": on, "payer_kind": "marketplace", "payee_regime": "household",
                      "business_line": line, "amount": {"amount": revenue.to_string(), "currency": "VND"}});
    let (status, answer) = call(app, "POST", "/withholding", "ops", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let parts = answer["data"]["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| (part["tax_kind"].as_str().unwrap().to_owned(), amount(part)))
        .collect();
    (parts, answer["data"]["snapshot"]["rates"].to_string())
}

fn parts(pit: i64, vat: i64) -> Vec<(String, i64)> {
    vec![("pit".to_owned(), pit), ("vat".to_owned(), vat)]
}

#[tokio::test]
async fn khau_tru_thay_doi_can_cu_ngay_01_07_2026() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        // Ba nhóm cũ giữ tỉ lệ; ngày cuối của NĐ 117/2025 là 30/6/2026, NĐ 252/2026 từ 01/7/2026.
        for (line, pit, vat) in [
            ("goods", 5_000, 10_000),
            ("services", 20_000, 50_000),
            ("production_transport", 15_000, 30_000),
        ] {
            let (before, basis_before) = withheld(&app, "2026-06-30", line, 1_000_000).await;
            assert_eq!(before, parts(pit, vat), "{line}");
            assert!(basis_before.contains("117/2025"), "{basis_before}");
            assert!(!basis_before.contains("Decree 252/2026/ND-CP Articles"), "{basis_before}");
            let (after, basis_after) = withheld(&app, "2026-07-01", line, 1_000_000).await;
            assert_eq!(after, parts(pit, vat), "{line}");
            assert!(basis_after.contains("252/2026"), "{basis_after}");
        }
        // Nhóm mới từ NĐ 252/2026 (tỉ lệ của luật thuế). Trước 01/7/2026 NĐ 117/2025 chỉ có ba nhóm: giao dịch
        // ngoài ba nhóm khấu trừ mức cao nhất, GTGT 5% + TNCN 2% (Điều 5 khoản 2 điểm c; kiểm độc lập 03/12/2026).
        for line in ["other", "digital_content"] {
            assert_eq!(
                withheld(&app, "2025-07-01", line, 1_000_000).await.0,
                parts(20_000, 50_000)
            );
            let (before, basis) = withheld(&app, "2026-06-30", line, 1_000_000).await;
            assert_eq!(before, parts(20_000, 50_000), "{line}");
            assert!(basis.contains("point c"), "{basis}");
            assert!(withheld(&app, "2025-06-30", line, 1_000_000).await.0.is_empty());
        }
        assert_eq!(withheld(&app, "2026-07-01", "other", 1_000_000).await.0, parts(10_000, 20_000));
        assert_eq!(
            withheld(&app, "2026-07-01", "digital_content", 1_000_000).await.0,
            parts(50_000, 50_000)
        );
        // Từ ngày bắt đầu của NĐ 117/2025.
        assert_eq!(withheld(&app, "2025-07-01", "goods", 1_000_000).await.0, parts(5_000, 10_000));
        assert!(withheld(&app, "2025-06-30", "goods", 1_000_000).await.0.is_empty());
    })
    .await
    .unwrap();
}

/// Ngưỡng 1 tỷ đ của hoá đơn: quy tắc máy tính tiền cũ (NĐ 70/2025, từ 1 tỷ gồm đúng 1 tỷ) tới hết 04/3/2026; từ
/// 05/3/2026 (NĐ 68/2026 sửa bởi NĐ 141/2026) chỉ trên 1 tỷ, và đúng 1 tỷ không bắt buộc hoá đơn điện tử; từ
/// 01/7/2026 (NĐ 254/2026) không còn quy tắc máy tính tiền. Hồ sơ thuế nhận ngành `digital_content`.
#[tokio::test]
async fn nguong_hoa_don_1_ty_truoc_va_sau_05_03_2026() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let engine = app.api::<dyn crate::api::TaxEngine>().unwrap();
        let tenant = app.default_tenant();
        let body = json!({"jurisdiction": "VN", "regime": "household",
                          "annual_revenue": {"amount": "1000000000", "currency": "VND"}});
        let uri = format!("/profiles/{}", tree.north.as_uuid());
        let (status, saved) = call(&app, "PUT", &uri, "ops", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let day = |y, m, d| Date::new(y, m, d).unwrap();
        let before = engine
            .invoice_advice(&tenant, tree.store, day(2026, 3, 4), true)
            .await
            .unwrap()
            .unwrap();
        assert!(before.einvoice_required, "{before:?}");
        assert_eq!(before.kind.as_deref(), Some("cash_register_invoice"));
        assert!(before.legal_basis.iter().any(|basis| basis.contains("70/2025")), "{before:?}");
        let after = engine
            .invoice_advice(&tenant, tree.store, day(2026, 3, 5), true)
            .await
            .unwrap()
            .unwrap();
        assert!(!after.einvoice_required, "{after:?}");
        assert_eq!(after.kind, None);
        assert!(after.legal_basis.iter().any(|basis| basis.contains("141/2026")), "{after:?}");

        // Trên 1 tỷ: máy tính tiền bắt buộc khi bán tại quầy tới hết 30/6/2026; từ 01/7/2026 NĐ 254/2026 thay NĐ
        // 123/2020 và NĐ 70/2025, hộ chọn hoá đơn có mã hay máy tính tiền — vẫn bắt buộc hoá đơn điện tử.
        let body = json!({"jurisdiction": "VN", "regime": "household", "business_lines": ["digital_content"],
                          "annual_revenue": {"amount": "1000000001", "currency": "VND"}});
        let (status, saved) = call(&app, "PUT", &uri, "ops", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let june = engine
            .invoice_advice(&tenant, tree.store, day(2026, 6, 30), true)
            .await
            .unwrap()
            .unwrap();
        assert!(june.einvoice_required, "{june:?}");
        assert_eq!(june.kind.as_deref(), Some("cash_register_invoice"));
        let july = engine
            .invoice_advice(&tenant, tree.store, day(2026, 7, 1), true)
            .await
            .unwrap()
            .unwrap();
        assert!(july.einvoice_required, "{july:?}");
        assert_eq!(july.kind, None);
            })
    .await
    .unwrap();
}

/// Ngưỡng không chịu GTGT, TNCN của hộ kinh doanh: 1 tỷ đ cho cả kỳ tính thuế 2026 (NĐ 141/2026 hiệu lực 01/01/2026),
/// không còn bản 500 triệu từ 05/3/2026; là dữ liệu, đọc qua `/rules?on=`.
#[tokio::test]
async fn nguong_khong_chiu_thue_1_ty_tu_01_01_2026() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let rules_on = async |on: &str| -> Vec<Value> {
            let uri = format!("/rules?jurisdiction=VN&on={on}&limit=200");
            let (status, body) = call(&app, "GET", &uri, "ops", None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body["data"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|rule| rule["code"] == "household.tax_free_revenue")
                .cloned()
                .collect()
        };
        assert!(rules_on("2025-12-31").await.is_empty());
        for on in ["2026-01-01", "2026-03-05", "2026-12-31"] {
            let found = rules_on(on).await;
            assert_eq!(found.len(), 1, "{on}: {found:?}");
            assert_eq!(found[0]["value"]["annual_revenue_minor"], 1_000_000_000, "{on}");
            assert!(found[0]["legal_basis"].as_str().unwrap().contains("141/2026"));
        }
    })
    .await
    .unwrap();
}
