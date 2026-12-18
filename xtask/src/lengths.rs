//! Độ dài file `.rs`: file ngắn thì agent đọc trọn một lần, sửa không
//! giẫm nhau.
//!
//! - Quá [`WARN_LINES`] dòng: chỉ **in cảnh báo** (không làm gate đỏ) — tách theo trách nhiệm khi
//!   có dịp sửa file đó.
//! - Quá [`MAX_LINES`] dòng: luật `file-length` **chặn**, không có danh sách miễn — tách file.
//!
//! Đếm mọi file `.rs` git theo dõi (cả test), trừ thư mục `target/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::boundaries::Violation;

// Giới hạn dùng chung với `cargo autoxide check` (module ngoài repo): hằng số ở `autoxide-cli`.
pub use autoxide_cli::file_length::{MAX_LINES, WARN_LINES};
/// Số file dài nhất nêu tên trong cảnh báo.
const WARN_SHOWN: usize = 10;

/// Kết quả: vi phạm (chặn) và dòng cảnh báo (chỉ in).
pub struct Lengths {
    pub violations: Vec<Violation>,
    pub warning: Option<String>,
}

pub fn check(root: &Path) -> Result<Lengths, String> {
    let files = rust_files(root)?;
    let mut lengths = BTreeMap::new();
    for file in &files {
        let Ok(text) = fs::read_to_string(root.join(file)) else {
            continue;
        };
        lengths.insert(file.clone(), text.lines().count());
    }
    Ok(evaluate(&lengths))
}

/// Phần không đọc đĩa của [`check`], để test được.
fn evaluate(lengths: &BTreeMap<String, usize>) -> Lengths {
    let violations = lengths
        .iter()
        .filter(|(_, lines)| **lines > MAX_LINES)
        .map(|(file, &lines)| Violation {
            rule: "file-length",
            location: file.clone(),
            message: autoxide_cli::file_length::over_limit(lines),
        })
        .collect();

    let mut long: Vec<(&String, usize)> =
        lengths.iter().filter(|(_, lines)| **lines > WARN_LINES).map(|(f, l)| (f, *l)).collect();
    long.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let warning = (!long.is_empty()).then(|| {
        let shown: Vec<String> = long
            .iter()
            .take(WARN_SHOWN)
            .map(|(file, lines)| format!("{file} ({lines})"))
            .collect();
        format!(
            "warning: {} .rs files are over {WARN_LINES} lines; split one by responsibility when you \
             work in it. Longest: {}",
            long.len(),
            shown.join(", ")
        )
    });
    Lengths { violations, warning }
}

/// File `.rs` git theo dõi hay mới thêm (chưa bị `.gitignore` loại). Mã nằm ở `autoxide-cli` (luật dùng chung đọc
/// cùng danh sách); giữ tên này để các luật của xtask gọi như trước.
pub(crate) fn rust_files(root: &Path) -> Result<Vec<String>, String> {
    autoxide_cli::source::git_rust_files(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(items: &[(&str, usize)]) -> BTreeMap<String, usize> {
        items.iter().map(|(file, lines)| ((*file).to_owned(), *lines)).collect()
    }

    #[test]
    fn chan_file_qua_dai_va_canh_bao_file_dai() {
        let lengths = map(&[("a.rs", 1300), ("b.rs", 1500), ("c.rs", 900), ("d.rs", 100)]);
        let result = evaluate(&lengths);
        let found: Vec<&str> =
            result.violations.iter().map(|violation| violation.location.as_str()).collect();
        assert_eq!(found, ["a.rs", "b.rs"]);
        let warning = result.warning.unwrap();
        assert!(warning.starts_with("warning: 3 .rs files"), "{warning}");
        assert!(warning.contains("b.rs (1500), a.rs (1300), c.rs (900)"), "{warning}");
    }
}
