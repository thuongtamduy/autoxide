//! Test đơn vị của `service.rs` (tách ra file riêng, chỉ di chuyển code).

use super::*;

#[test]
fn dia_chi_la_bi_tu_choi_va_khoa_chong_trung() {
    assert!(mailbox_ok("Ada <ada@example.com>"));
    assert!(!mailbox_ok("\"<owner@shop.example>\"@evil.com"));
    assert!(!mailbox_ok("ada@example.com\r\nBcc: x@example.com"));
    let long = "k".repeat(400);
    let key = unique_key(&long, Role::Bcc, "ada@example.com");
    assert!(key.len() <= 200, "{key}");
    assert_eq!(unique_key("x:1", Role::To, "ada@example.com"), "mail:x:1");
    assert_eq!(
        unique_key("x:1", Role::Cc, "ada@example.com"),
        unique_key("x:1", Role::Bcc, "ada@example.com")
    );
}
