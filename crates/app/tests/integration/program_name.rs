//! Chương trình đặt tên khác (`Autoxide::new().name("acme")`): lời nhắc lệnh trong lỗi, bằng tiếng Anh và bản dịch
//! tiếng Việt, dùng tên đó thay vì `autoxide`.
//!
//! Đặt tên trong chính tiến trình test: các test khác của chương trình test này chạy binary `autoxide` ở tiến trình
//! con, nên không bị tên `acme` ảnh hưởng.

use autoxide_kernel::i18n::{Language, Translations};

#[test]
fn loi_nhac_lenh_dung_ten_chuong_trinh() {
    autoxide_host::program::set_name("acme");
    assert_eq!(autoxide_kernel::program::name(), "acme");
    assert_eq!(autoxide_kernel::program::command("doctor"), "acme doctor");

    let error = autoxide_host::migration::pending_error(&[]);
    let english = error.message();
    assert!(english.contains("`acme migrate up`"), "{english}");
    assert!(english.contains("`acme migrate status`"), "{english}");
    assert!(!english.contains("autoxide"), "{english}");
    assert!(!english.contains("{program}"), "{english}");

    let translations = Translations::new(Vec::new()).unwrap();
    let vietnamese = translations.message(&error, Language::Vi);
    assert_ne!(vietnamese, english, "phải có bản dịch tiếng Việt");
    assert!(vietnamese.contains("`acme migrate up`"), "{vietnamese}");
    assert!(vietnamese.contains("`acme migrate status`"), "{vietnamese}");
    assert!(!vietnamese.contains("autoxide"), "{vietnamese}");
}
