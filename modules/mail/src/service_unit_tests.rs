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

/// Tổng thời gian thử lại của job `mail.send` theo lịch chờ của kernel (2, 4, 8… giây, trần một giờ từ lần 12, nhân hệ
/// số 0,5–1): ít nhất 2 ngày, nhiều nhất dưới 5 ngày (RFC 5321 §4.5.4.1: thử lại vài ngày).
#[test]
fn thu_lai_vai_ngay_truoc_khi_bo() {
    let full: u64 = (1..SEND_ATTEMPTS)
        .map(|attempt| 2u64.pow(u32::try_from(attempt.min(12)).unwrap()).min(3600))
        .sum();
    let day = 24 * 3600;
    assert!(full / 2 >= 2 * day, "shortest {} s", full / 2);
    assert!(full < 5 * day, "longest {full} s");
}
