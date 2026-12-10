// Test đơn vị của phần thuần (gộp gói, kỳ tháng); phần chạm database test ở `tests/integration/plans.rs`
// (kernel) và `e2e::plans` (binary), trên cả SQLite và Postgres.

use super::ledger::{month_start, seconds_to_next_month};
use super::*;
use crate::entitlement::Feature;

const COUPONS: Feature = Feature::new("shop.coupons", "Coupons.");
const PRODUCTS: Limit = Limit::count("shop.products", "Products.");

fn catalog() -> EntitlementCatalog {
    let (catalog, problems) = EntitlementCatalog::build(vec![
        ("shop", false, vec![COUPONS], vec![PRODUCTS]),
        ("blog", false, vec![], vec![]),
    ]);
    assert!(problems.is_empty(), "{problems:?}");
    catalog
}

fn plan(modules: &[&str], features: &[&str], limits: &[(&str, Option<i64>)]) -> Plan {
    Plan {
        id: Uuid::now_v7(),
        code: "basic".to_owned(),
        name: "Basic".to_owned(),
        is_default: false,
        modules: modules.iter().map(|name| (*name).to_owned()).collect(),
        features: features.iter().map(|name| (*name).to_owned()).collect(),
        limits: limits.iter().map(|(key, value)| ((*key).to_owned(), *value)).collect(),
        created_at: Timestamp::now(),
        updated_at: Timestamp::now(),
    }
}

#[test]
fn sao_la_moi_module_va_tinh_nang() {
    let granted = compose(&plan(&["*"], &["*"], &[]), &BTreeMap::new(), &catalog());
    assert!(!granted.unrestricted);
    assert!(granted.has_module("shop") && granted.has_module("blog"));
    assert!(granted.has_feature("shop.coupons"));
    assert_eq!(granted.limit("shop.products"), None, "gói không đặt thì không giới hạn");
}

#[test]
fn danh_sach_chi_bat_dung_thu_da_ke() {
    let granted = compose(
        &plan(&["shop"], &[], &[("shop.products", Some(10))]),
        &BTreeMap::new(),
        &catalog(),
    );
    assert!(granted.has_module("shop") && !granted.has_module("blog"));
    assert!(!granted.has_feature("shop.coupons"));
    assert_eq!(granted.limit("shop.products"), Some(10));
}

#[test]
fn ghi_de_cua_khach_thay_muc_cua_goi() {
    let overrides: BTreeMap<String, Option<i64>> =
        [("shop.products".to_owned(), None), ("shop.products.store".to_owned(), Some(2))]
            .into_iter()
            .collect();
    let granted =
        compose(&plan(&["*"], &["*"], &[("shop.products", Some(10))]), &overrides, &catalog());
    assert_eq!(granted.limit("shop.products"), None, "ghi đè `null`: không giới hạn");
    assert_eq!(granted.limit("shop.products.store"), Some(2));
}

#[test]
fn ky_thang_va_giay_toi_ky_sau() {
    let at = Timestamp::from_utc(2026, 1, 31, 23, 59, 0).unwrap();
    assert_eq!(month_start(at), "2026-01-01");
    assert_eq!(seconds_to_next_month(at), 60);
    let end = Timestamp::from_utc(2026, 12, 15, 0, 0, 0).unwrap();
    assert_eq!(month_start(end), "2026-12-01");
    assert_eq!(seconds_to_next_month(end), 17 * 86_400);
}
