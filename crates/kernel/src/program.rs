//! The name of the running program, for messages that tell the operator which command to type.
//!
//! A server built from Autoxide may be named something else (`autoxide::Autoxide::new().name("acme")`): its messages
//! must say `acme migrate up`, not `autoxide migrate up`. Write the command with [`command`] in text built at run time,
//! or with the `{program}` placeholder in an error's English sentence and its translations: every error and every
//! translated sentence fills `{program}` with [`name`] when it has no value of its own for it.

use std::sync::OnceLock;

// Đặt một lần khi chương trình chạy (`Autoxide::run_from`), đọc ở mọi nơi: biến toàn cục thay vì truyền tên qua mọi
// hàm. `OnceLock` (khác `static mut` của C) an toàn khi nhiều thread cùng đọc; lần đặt sau lần đầu bị bỏ qua.
static NAME: OnceLock<&'static str> = OnceLock::new();

/// The name used before [`set_name`] is called (and by the official binary).
pub(crate) const DEFAULT_NAME: &str = "autoxide";

/// The name of the running program (`autoxide` unless the program named itself otherwise).
pub fn name() -> &'static str {
    NAME.get().copied().unwrap_or(DEFAULT_NAME)
}

/// The command line `arguments` prefixed with the program name: `command("migrate up")` is `autoxide migrate up` in
/// the official binary, `acme migrate up` in a program named `acme`.
pub fn command(arguments: &str) -> String {
    command_of(name(), arguments)
}

/// The value of the placeholder `{name}` that error messages and translations fill without being given one:
/// `{program}` is the program name.
pub(crate) fn value_of(placeholder: &str) -> Option<&'static str> {
    (placeholder == "program").then(name)
}

fn command_of(program: &str, arguments: &str) -> String {
    format!("{program} {arguments}")
}

/// Names the running program, once, when it starts. Later calls change nothing; returns whether this call set it.
// Chỉ binary gọi (qua `autoxide_kernel::host::program`).
#[cfg_attr(not(feature = "host"), allow(dead_code))]
pub(crate) fn set_name(name: &'static str) -> bool {
    NAME.set(name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_mac_dinh_la_autoxide() {
        // Kernel không gọi `set_name` trong test của nó: tên luôn là mặc định.
        assert_eq!(name(), "autoxide");
        assert_eq!(command("migrate up"), "autoxide migrate up");
    }

    #[test]
    fn loi_va_ban_dich_tu_dien_ten_chuong_trinh() {
        let error = crate::error::Error::conflict(
            "kernel.migrations_pending",
            "run `{program} migrate up`",
        )
        .with_param("count", 1)
        .with_param("first", "notes/m0001");
        assert_eq!(error.message(), "run `autoxide migrate up`");
        // Bản dịch tiếng Việt thật của kernel cũng chèn tên chương trình.
        let translations = crate::i18n::Translations::new(Vec::new()).unwrap();
        let vietnamese = translations.message(&error, crate::i18n::Language::Vi);
        assert!(vietnamese.contains("`autoxide migrate up`"), "{vietnamese}");
        assert!(!vietnamese.contains("{program}"), "{vietnamese}");
        // Lỗi tự gán `program` thì giữ giá trị của nó.
        let own = crate::error::Error::conflict("x", "{program}").with_param("program", "notes");
        assert_eq!(own.message(), "notes");
    }

    #[test]
    fn lenh_dung_ten_chuong_trinh_khac() {
        assert_eq!(command_of("acme", "migrate up --all"), "acme migrate up --all");
    }
}
