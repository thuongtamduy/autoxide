//! Gói `vn` bản 10: giảm 30% TNCN sàn khấu trừ thay cho hộ / cá nhân kinh doanh cư trú, doanh thu năm ≤ 10 tỷ, từ
//! 29/10/2026 (NĐ 398/2026/NĐ-CP) tới hết kỳ tính thuế 2027 (NQ 43/2026/QH16). Engine chỉ báo mức giảm có điều kiện
//! (trần doanh thu năm); thành phần vẫn đủ mức — bên trả không theo dõi doanh thu năm thì khấu trừ đủ.

use super::*;

async fn withholding(app: &TestApp, on: &str, resident: Option<bool>) -> Value {
    let mut body = json!({"jurisdiction": "VN", "on": on, "payer_kind": "marketplace", "payee_regime": "household",
                          "business_line": "services", "amount": {"amount": "1000000", "currency": "VND"}});
    if let Some(resident) = resident {
        body["payee_resident"] = resident.into();
    }
    let (status, answer) = call(app, "POST", "/withholding", "ops", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["data"].clone()
}

#[tokio::test]
async fn giam_30_phan_tram_tncn_tu_29_10_2026_toi_het_2027() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        // Trước ngày NĐ 398/2026 có hiệu lực: không giảm.
        let before = withholding(&app, "2026-10-28", None).await;
        assert!(before["reductions"].as_array().unwrap().is_empty(), "{before}");
        for day in ["2026-10-29", "2027-12-31"] {
            let found = withholding(&app, day, None).await;
            // Thành phần vẫn đủ mức: dịch vụ 5% GTGT + 2% TNCN.
            assert_eq!(amount(&found["total"]), 70_000, "{found}");
            let reductions = found["reductions"].as_array().unwrap();
            assert_eq!(reductions.len(), 1, "{found}");
            let reduction = &reductions[0];
            // Chỉ TNCN: 30% của 20.000.
            assert_eq!(reduction["tax_kind"], "pit");
            assert_eq!(reduction["percent"], "30");
            assert_eq!(amount(&reduction["amount"]), 6_000);
            assert_eq!(amount(&reduction["annual_revenue_cap"]), 10_000_000_000);
            assert!(reduction["legal_basis"].as_str().unwrap().contains("398/2026"));
            assert!(found["snapshot"]["reductions"].to_string().contains("43/2026/QH16"));
        }
        // Hết kỳ tính thuế 2027.
        let after = withholding(&app, "2028-01-01", None).await;
        assert!(after["reductions"].as_array().unwrap().is_empty(), "{after}");
        // Người không cư trú: không giảm.
        let foreign = withholding(&app, "2026-11-15", Some(false)).await;
        assert!(foreign["reductions"].as_array().unwrap().is_empty(), "{foreign}");
        assert_eq!(foreign["snapshot"]["payee_resident"], false);
    })
    .await
    .unwrap();
}

/// Hồ sơ thuế mặc định cư trú; đặt `tax_resident: false` thì giữ lại, kể cả khi PUT sau không gửi trường này.
#[tokio::test]
async fn ho_so_thue_co_cu_tru() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let uri = format!("/profiles/{}", tree.north.as_uuid());
        let mut profile = json!({"jurisdiction": "VN", "tax_code": "001234567890", "regime": "household",
                                 "business_lines": ["goods"]});
        let (status, body) = call(&app, "PUT", &uri, "ops", Some(profile.clone())).await;
        assert_eq!((status, body["data"]["tax_resident"].as_bool()), (StatusCode::OK, Some(true)), "{body}");
        profile["tax_resident"] = false.into();
        let (status, body) = call(&app, "PUT", &uri, "ops", Some(profile)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, body) = call(&app, "GET", &uri, "ops", None).await;
        assert_eq!(body["data"]["tax_resident"], false, "{body}");
        // PUT không gửi `tax_resident` (client cũ): giữ không cư trú, không lặng lẽ đặt lại cư trú.
        let unaware = json!({"jurisdiction": "VN", "tax_code": "001234567890", "regime": "household",
                             "business_lines": ["services"]});
        let (status, body) = call(&app, "PUT", &uri, "ops", Some(unaware)).await;
        assert_eq!((status, body["data"]["tax_resident"].as_bool()), (StatusCode::OK, Some(false)), "{body}");
    })
    .await
    .unwrap();
}
