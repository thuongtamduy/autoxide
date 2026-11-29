//! Test thuần (không database) của phần tra bảng thuế trong service: mã số thuế, hiệu lực nửa mở, múi giờ
//! của vùng thuế và cảnh báo thuế suất sắp hết hạn của `autoxide doctor` (issue #658: các nhánh này trước
//! đây không có test nào bắt được khi bị sửa sai).

use super::*;

#[test]
fn ma_so_thue_10_12_13_so() {
    for good in ["0101234567", "001234567890", "0101234567001", "0101234567-001"] {
        assert!(valid_tax_code(good), "{good}");
    }
    for bad in ["010123456", "01012345678", "0101234567_001", "01012a4567"] {
        assert!(!valid_tax_code(bad), "{bad}");
    }
}

#[test]
fn hieu_luc_nua_mo() {
    assert!(in_force("2025-07-01", Some("2027-01-01"), "2026-12-31"));
    assert!(!in_force("2025-07-01", Some("2027-01-01"), "2027-01-01"));
    assert!(in_force("2027-01-01", None, "2027-01-01"));
    assert!(!in_force("2027-01-01", None, "2026-12-31"));
}

// ---- Múi giờ của vùng thuế ------------------------------------------------------------------

fn jurisdiction(code: &str) -> jurisdiction::Model {
    jurisdiction::Model {
        code: code.to_owned(),
        name: code.to_owned(),
        default_currency: "VND".to_owned(),
        pack_code: "test".to_owned(),
        pack_version: 1,
    }
}

fn rule(jurisdiction: &str, code: &str, zone: &str, from: &str, to: Option<&str>) -> rule::Model {
    rule::Model {
        id: uuid::Uuid::now_v7(),
        jurisdiction: jurisdiction.to_owned(),
        code: code.to_owned(),
        value: json!({ "time_zone": zone }).to_string(),
        effective_from: from.to_owned(),
        effective_to: to.map(str::to_owned),
        legal_basis: "test".to_owned(),
        pack_version: 1,
    }
}

fn at(text: &str) -> Timestamp {
    Timestamp::parse_rfc3339(text).unwrap()
}

fn day(year: i16, month: i8, day: i8) -> Date {
    Date::new(year, month, day).unwrap()
}

#[test]
fn ngay_thue_theo_mui_gio_cua_dung_vung_dung_quy_tac_dang_hieu_luc() {
    // 18:00 UTC ngày 31/12/2026 là 01:00 ngày 01/01/2027 ở Việt Nam (UTC+7), vẫn là 31/12 ở UTC−5.
    let moment = at("2026-12-31T18:00:00Z");
    let tables = Tables {
        jurisdictions: vec![jurisdiction("VN"), jurisdiction("US")],
        rules: vec![
            rule("US", TIME_ZONE_RULE, "America/New_York", "2025-01-01", None),
            rule("VN", TIME_ZONE_RULE, "Asia/Ho_Chi_Minh", "2025-01-01", None),
        ],
        ..Tables::default()
    };
    assert_eq!(jurisdiction_date_in(&tables, "VN", moment), Some(day(2027, 1, 1)));
    // Không lấy nhầm quy tắc của vùng khác.
    assert_eq!(jurisdiction_date_in(&tables, "US", moment), Some(day(2026, 12, 31)));
    assert_eq!(jurisdiction_date_in(&tables, "XX", moment), None);

    // Quy tắc khác mã (dù có `time_zone`) không phải múi giờ của vùng.
    let other_code = Tables {
        rules: vec![rule("VN", "einvoice.something", "Asia/Ho_Chi_Minh", "2025-01-01", None)],
        ..Tables::default()
    };
    assert_eq!(jurisdiction_date_in(&other_code, "VN", moment), None);

    // Quy tắc chưa tới ngày hiệu lực hay đã hết hiệu lực thì không dùng.
    let not_yet = Tables {
        rules: vec![rule("VN", TIME_ZONE_RULE, "Asia/Ho_Chi_Minh", "2027-06-01", None)],
        ..Tables::default()
    };
    assert_eq!(jurisdiction_date_in(&not_yet, "VN", moment), None);
    let ended = Tables {
        rules: vec![rule(
            "VN",
            TIME_ZONE_RULE,
            "Asia/Ho_Chi_Minh",
            "2025-01-01",
            Some("2026-06-01"),
        )],
        ..Tables::default()
    };
    assert_eq!(jurisdiction_date_in(&ended, "VN", moment), None);
}

#[test]
fn doctor_chi_ra_dung_vung_thieu_mui_gio() {
    let moment = at("2026-06-01T00:00:00Z");
    let tables = Tables {
        jurisdictions: vec![jurisdiction("VN"), jurisdiction("XX"), jurisdiction("YY")],
        rules: vec![
            rule("VN", TIME_ZONE_RULE, "Asia/Ho_Chi_Minh", "2025-01-01", None),
            // YY khai múi giờ nhưng đã hết hiệu lực: coi như thiếu.
            rule("YY", TIME_ZONE_RULE, "Asia/Bangkok", "2025-01-01", Some("2026-01-01")),
        ],
        ..Tables::default()
    };
    assert_eq!(without_time_zone(&tables, moment), ["XX", "YY"]);
    let complete = Tables {
        jurisdictions: vec![jurisdiction("VN")],
        rules: vec![rule("VN", TIME_ZONE_RULE, "Asia/Ho_Chi_Minh", "2025-01-01", None)],
        ..Tables::default()
    };
    assert!(without_time_zone(&complete, moment).is_empty());
}

// ---- Thuế suất sắp hết hạn ------------------------------------------------------------------

fn rate(category: &str, stage: i32, from: &str, to: Option<&str>) -> rate::Model {
    rate::Model {
        id: uuid::Uuid::now_v7(),
        jurisdiction: "VN".to_owned(),
        category_code: category.to_owned(),
        tax_kind: "vat".to_owned(),
        basis: "percent".to_owned(),
        rate_percent: "8".to_owned(),
        per_unit_minor: None,
        per_unit_currency: None,
        stage,
        effective_from: from.to_owned(),
        effective_to: to.map(str::to_owned),
        legal_basis: "test".to_owned(),
        pack_version: 1,
    }
}

#[test]
fn chua_nhap_goi_thi_khong_co_bang_thue_suat() {
    assert_eq!(expiring(&[], day(2026, 11, 1), 60), None);
}

/// Cửa sổ cảnh báo là (hôm nay, hôm nay + số ngày]: hết hạn hôm nay hay trước đó là đã qua (bản kế tiếp,
/// nếu thiếu, đã làm tính thuế báo lỗi rồi), hết hạn sau cửa sổ thì chưa cần báo.
#[test]
fn canh_bao_het_han_dung_bien_cua_so() {
    let today = day(2026, 11, 1);
    // 60 ngày sau 01/11/2026 là 31/12/2026.
    let rates = [
        rate("vat.open_ended", 2, "2025-07-01", None),
        rate("vat.ended_before", 2, "2025-07-01", Some("2026-10-01")),
        rate("vat.ends_today", 2, "2025-07-01", Some("2026-11-01")),
        rate("vat.ends_tomorrow", 2, "2025-07-01", Some("2026-11-02")),
        rate("vat.ends_on_limit", 2, "2025-07-01", Some("2026-12-31")),
        rate("vat.ends_after_limit", 2, "2025-07-01", Some("2027-01-01")),
        rate("vat.ends_far_later", 2, "2025-07-01", Some("2028-01-01")),
    ];
    assert_eq!(
        expiring(&rates, today, 60),
        Some(vec![
            "VN vat.ends_on_limit (8%) ends on 2026-12-31".to_owned(),
            "VN vat.ends_tomorrow (8%) ends on 2026-11-02".to_owned(),
        ])
    );
    // Cửa sổ 0 ngày: không gì trong (hôm nay, hôm nay].
    assert_eq!(expiring(&rates, today, 0), Some(vec![]));
}

/// Bản nối tiếp phải cùng vùng, cùng nhóm, cùng tầng và bắt đầu đúng ngày bản trước hết hạn; lệch một
/// trong bốn thì vẫn là thiếu.
#[test]
fn ban_noi_tiep_phai_cung_vung_nhom_tang_va_noi_lien() {
    let today = day(2026, 11, 1);
    let ending = || rate("vat.standard_reducible", 2, "2025-07-01", Some("2027-01-01"));
    let check = |next: rate::Model| expiring(&[ending(), next], today, 90).unwrap();
    let warned = vec!["VN vat.standard_reducible (8%) ends on 2027-01-01".to_owned()];

    assert!(check(rate("vat.standard_reducible", 2, "2027-01-01", None)).is_empty());

    let mut other_jurisdiction = rate("vat.standard_reducible", 2, "2027-01-01", None);
    other_jurisdiction.jurisdiction = "LA".to_owned();
    assert_eq!(check(other_jurisdiction), warned);
    assert_eq!(check(rate("vat.standard", 2, "2027-01-01", None)), warned);
    assert_eq!(check(rate("vat.standard_reducible", 1, "2027-01-01", None)), warned);
    // Hở một ngày.
    assert_eq!(check(rate("vat.standard_reducible", 2, "2027-01-02", None)), warned);
}

// ---- Bộ nhớ đệm bảng thuế -------------------------------------------------------------------

/// Chưa đặt thì trống; đặt rồi thì trả đúng bảng đã đặt (cùng `Arc`, không đọc lại database); `clear` (nhập
/// gói ở máy chủ này) làm trống ngay.
#[test]
fn bo_nho_dem_bang_thue_dat_lay_va_xoa() {
    let cache = TablesCache::new();
    assert!(cache.get().is_none());
    let tables = Arc::new(Tables { jurisdictions: vec![jurisdiction("VN")], ..Tables::default() });
    cache.put(tables.clone());
    let found = cache.get().unwrap();
    assert!(Arc::ptr_eq(&found, &tables));
    assert_eq!(found.jurisdictions[0].code, "VN");
    cache.clear();
    assert!(cache.get().is_none());
}

/// Bảng đã giữ quá [`TTL`] thì coi như trống: máy chủ khác nhập gói thì máy chủ này thấy sau tối đa [`TTL`].
//
// So sánh `elapsed() < TTL` đổi thành `<=` là mutant tương đương: `Instant` không dừng lại, nên không test nào
// đứng đúng lúc tuổi của bảng bằng `TTL` tới từng nano giây (xem docs/quality/mutation.json, `equivalent`).
#[test]
fn bo_nho_dem_qua_ttl_thi_doc_lai() {
    let cache = TablesCache::new();
    let Some(old) = Instant::now().checked_sub(TTL + Duration::from_secs(1)) else {
        // Máy vừa khởi động chưa tới 61 giây: không dựng được mốc cũ, bỏ qua phần này.
        return;
    };
    *cache.0.lock().unwrap() = Some((old, Arc::new(Tables::default())));
    assert!(cache.get().is_none());
    let Some(fresh) = Instant::now().checked_sub(TTL - Duration::from_secs(5)) else { return };
    *cache.0.lock().unwrap() = Some((fresh, Arc::new(Tables::default())));
    assert!(cache.get().is_some());
}

// ---- Chuỗi thuế suất ------------------------------------------------------------------------

fn category(code: &str) -> category::Model {
    category::Model {
        id: uuid::Uuid::now_v7(),
        jurisdiction: "VN".to_owned(),
        code: code.to_owned(),
        name_en: code.to_owned(),
        name_vi: code.to_owned(),
        tax_kind: "env".to_owned(),
        pack_version: 1,
    }
}

/// Thuế theo đơn vị (vd thuế bảo vệ môi trường tính theo lít): chuỗi mang số tiền mỗi đơn vị đọc từ hai cột
/// `per_unit_minor` / `per_unit_currency`; thiếu một trong hai thì không có số tiền. Chuỗi theo tầng tăng
/// dần, chỉ gồm thuế suất đang hiệu lực.
#[test]
fn chuoi_thue_suat_doc_so_tien_moi_don_vi_va_xep_theo_tang() {
    let mut fuel = rate("env.fuel", 0, "2025-01-01", None);
    fuel.basis = "per_unit".to_owned();
    fuel.rate_percent = "0".to_owned();
    fuel.per_unit_minor = Some(2_000);
    fuel.per_unit_currency = Some("VND".to_owned());
    let mut half = rate("env.fuel", 1, "2025-01-01", None);
    half.basis = "per_unit".to_owned();
    half.per_unit_minor = Some(500);
    let vat = rate("env.fuel", 2, "2025-01-01", None);
    let expired = rate("env.fuel", 3, "2024-01-01", Some("2025-01-01"));
    let tables = Tables {
        categories: vec![category("env.fuel")],
        rates: vec![vat, expired, half, fuel],
        ..Tables::default()
    };
    let chain = TaxService::chain(&tables, "VN", "env.fuel", day(2026, 6, 1)).unwrap();
    let stages: Vec<i32> = chain.iter().map(|found| found.stage).collect();
    assert_eq!(stages, [0, 1, 2]);
    assert_eq!(chain[0].basis, Basis::PerUnit);
    assert_eq!(chain[0].per_unit, Some(Money::new(2_000, Currency::VND)));
    assert_eq!(chain[1].per_unit, None);
    assert_eq!(chain[2].per_unit, None);

    let unknown = TaxService::chain(&tables, "VN", "env.nope", day(2026, 6, 1)).unwrap_err();
    assert_eq!(unknown.code(), "tax.category_unknown");
    let missing = TaxService::chain(&tables, "VN", "env.fuel", day(2023, 6, 1)).unwrap_err();
    assert_eq!(missing.code(), "tax.rate_missing");
}
