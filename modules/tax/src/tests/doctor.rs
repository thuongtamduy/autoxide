//! `autoxide doctor` của `tax`: kiểm thuế suất sắp hết hạn (cửa sổ `AUTOXIDE_TAX_EXPIRY_WARNING_DAYS`). Chỉ khẳng
//! định hành vi đang có.

use super::*;
use autoxide_kernel::unstable::doctor::{Finding, Status};

async fn expiry(app: &TestApp) -> Finding {
    let checks = app.modules().checks();
    let (_, check) = checks
        .iter()
        .find(|(module, check)| *module == "tax" && check.name == "tax_rates")
        .unwrap();
    check.run().await
}

/// Gói `zz` có một thuế suất hết hạn sau `days` ngày, không có bản nối tiếp.
fn ending_pack(days: i64) -> Value {
    let end =
        Timestamp::now().date_utc().checked_add_days(days).unwrap().format("%Y-%m-%d").to_string();
    json!({
        "code": "zz", "version": 1, "checked_on": "2026-01-01", "source_note": "test",
        "jurisdictions": [{"code": "ZZ", "name": "Zed", "default_currency": "VND"}],
        "categories": [{"jurisdiction": "ZZ", "code": "vat.zz", "name_en": "Z", "name_vi": "Z", "tax_kind": "vat"}],
        "rates": [{"jurisdiction": "ZZ", "category_code": "vat.zz", "tax_kind": "vat", "basis": "percent",
                   "rate_percent": "5", "stage": 2, "effective_from": "2025-01-01", "effective_to": end,
                   "legal_basis": "test"}],
        "rules": [{"jurisdiction": "ZZ", "code": "tax_date.time_zone", "value": {"time_zone": "UTC"},
                   "effective_from": "2025-01-01", "effective_to": null, "legal_basis": "test"}],
    })
}

async fn tax_app(test: &TestDatabase, days: Option<&str>) -> TestApp {
    let mut builder = TestApp::builder(test).user("ops", 1, &["tax.read", "tax.packs_manage"]);
    if let Some(days) = days {
        builder = builder.setting("AUTOXIDE_TAX_EXPIRY_WARNING_DAYS", days);
    }
    builder.module(crate::module()).build().await.unwrap()
}

#[tokio::test]
async fn doctor_thue_suat_deu_co_ban_noi_tiep_thi_dat() {
    TestDatabase::run(async |test| {
        let app = tax_app(test, None).await;
        let finding = expiry(&app).await;
        assert_eq!(finding.status, Status::Warning, "{finding:?}");
        assert!(finding.message.contains("No tax data pack is imported"), "{finding:?}");
        let pack: Value = serde_json::from_str(crate::pack::BUNDLED_VN).unwrap();
        let (status, body) = call(&app, "POST", "/packs", "ops", Some(json!({"pack": pack}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let finding = expiry(&app).await;
        assert_eq!(finding.status, Status::Ok, "{finding:?}");
        assert!(
            finding.message.contains("Every tax rate in force has a rate after it"),
            "{finding:?}"
        );
    })
    .await
    .unwrap();
}

/// Cửa sổ cảnh báo đọc từ cấu hình: hết hạn sau 200 ngày thì mặc định (60) không báo, cấu hình 365 thì báo.
#[tokio::test]
async fn doctor_cua_so_canh_bao_theo_cau_hinh() {
    TestDatabase::run(async |test| {
        for (days, expected) in [(None, Status::Ok), (Some("365"), Status::Warning)] {
            let app = tax_app(test, days).await;
            let (status, body) =
                call(&app, "POST", "/packs", "ops", Some(json!({"pack": ending_pack(200)}))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let finding = expiry(&app).await;
            assert_eq!(finding.status, expected, "{days:?}: {finding:?}");
            if expected == Status::Warning {
                assert!(finding.message.contains("vat.zz"), "{finding:?}");
            }
        }
    })
    .await
    .unwrap();
}
