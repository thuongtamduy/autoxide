// Test đơn vị của phần thuần (kỳ tháng, bảng hạn mức); phần chạm database test ở `tests/integration/limits.rs` (kernel)
// và `e2e::limits` (binary), trên cả SQLite và Postgres.

use super::ledger::{month_start, seconds_to_next_month};
use super::*;

const PRODUCTS: Limit = Limit::count("shop.products", "Products.").per("kind");

#[test]
fn bang_han_muc_co_moi_khoa_da_khai_va_muc_rieng_cua_phan() {
    let (catalog, problems) = EntitlementCatalog::build(vec![("shop", vec![PRODUCTS])]);
    assert!(problems.is_empty(), "{problems:?}");
    let levels: Levels =
        [("shop.products.store".to_owned(), Some(2)), ("gone.things".to_owned(), Some(1))].into();
    let used = [("shop.products".to_owned(), 3)].into();
    let shown: Vec<_> = view::statuses(&levels, Some(&used), &catalog)
        .into_iter()
        .map(|status| (status.key, status.max, status.used))
        .collect();
    // Khoá của module đã gỡ không hiện; hạn mức không đặt mức hiện `max` null.
    assert_eq!(
        shown,
        [
            ("shop.products".to_owned(), None, Some(3)),
            ("shop.products.store".to_owned(), Some(2), Some(0)),
        ]
    );
    assert!(view::statuses(&levels, None, &catalog).iter().all(|status| status.used.is_none()));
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
