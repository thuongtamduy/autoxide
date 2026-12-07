//! Luật `cross-tenant` (G20): mọi lý do xuyên khách mà module khai (`CrossTenant::new("<module>.<lý do>", …)`, khai trong
//! `Manifest::cross_tenant`) nằm trong `xtask/cross-tenant-baseline.txt`, và ngược lại.
//!
//! Lý do xuyên khách là bề mặt nhạy cảm nhất của module: mỗi cái cho module mở khách khác, quét mọi khách hay mọi
//! database. Kernel đã từ chối lý do module chưa khai lúc chạy; danh sách này làm mỗi lý do MỚI hiện ra trong diff
//! của chính file này, để người kiểm độc lập (luật của CLAUDE.md cho thay đổi chạm cách ly khách) thấy và rà. Thêm lý
//! do: ghi một dòng `<khoá>` vào file; bỏ lý do: xoá dòng của nó (dòng thừa cũng đỏ, để file luôn đúng).
//!
//! Đọc khoá là chuỗi ngay sau `CrossTenant::new(` (theo token, cả tên khác) trong mã không phải test của module. Khoá
//! dựng bằng cách khác (hằng nối chuỗi, hàm bọc, macro) thì luật không thấy — kernel vẫn từ chối lý do không khai, nên chỉ mất phần "hiện ra trong diff".

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::boundaries::Violation;
use crate::source::{Source, aliases, is_test_file, tokens};

pub const RULE: &str = "cross-tenant";
pub const BASELINE: &str = "xtask/cross-tenant-baseline.txt";
const TYPE: &str = "CrossTenant";

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let listed_text = fs::read_to_string(root.join(BASELINE))
        .map_err(|error| format!("cannot read {BASELINE}: {error}"))?;
    let mut declared = Vec::new();
    for file in crate::lengths::rust_files(root)? {
        if !file.starts_with("modules/") || !file.contains("/src/") || is_test_file(&file) {
            continue;
        }
        let text = fs::read_to_string(root.join(&file))
            .map_err(|error| format!("cannot read {file}: {error}"))?;
        if text.contains(TYPE) {
            declared.extend(keys(&file, &text));
        }
    }
    Ok(compare(&listed(&listed_text), &declared))
}

/// Khoá trong file danh sách: một khoá mỗi dòng, `#` là chú thích.
fn listed(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `(khoá, file:dòng)` của mỗi `CrossTenant::new("…"` trong mã không phải test của `text`, đọc theo token: bắt cả
/// khoảng trắng quanh `::` và tên khác (`use … CrossTenant as R`, `type R = CrossTenant`).
fn keys(file: &str, text: &str) -> Vec<(String, String)> {
    let source = Source::new(text);
    let tokens = tokens(&source.code);
    let mut names = aliases(&tokens, TYPE);
    names.push(TYPE);
    let mut found = Vec::new();
    for (index, (token, _)) in tokens.iter().enumerate() {
        let at = |offset: usize| tokens.get(index + offset).map(|(text, _)| *text);
        if !names.contains(token)
            || at(1) != Some("::")
            || at(2) != Some("new")
            || at(3) != Some("(")
        {
            continue;
        }
        let Some((_, open)) = tokens.get(index + 3) else { continue };
        // Bản `code` đã che chuỗi; chuỗi đọc ở cùng vị trí trên bản nguyên văn.
        let rest = source.raw[open + 1..].trim_start();
        let Some(literal) = rest.strip_prefix('"') else { continue };
        if let Some((key, _)) = literal.split_once('"') {
            found.push((key.to_owned(), format!("{file}:{}", source.line_of(*open))));
        }
    }
    found
}

/// Vi phạm: khoá khai mà chưa có trong danh sách, và dòng của danh sách không còn khoá nào khai.
fn compare(listed: &BTreeSet<String>, declared: &[(String, String)]) -> Vec<Violation> {
    let mut violations = Vec::new();
    for (key, location) in declared {
        if !listed.contains(key) {
            violations.push(Violation {
                rule: RULE,
                location: location.clone(),
                message: format!(
                    "the cross-tenant reason `{key}` is not in {BASELINE}: a new cross-tenant access needs an \
                     independent review; add the key there on purpose"
                ),
            });
        }
    }
    let declared: BTreeSet<&str> = declared.iter().map(|(key, _)| key.as_str()).collect();
    for key in listed.iter().filter(|key| !declared.contains(key.as_str())) {
        violations.push(Violation {
            rule: RULE,
            location: BASELINE.to_owned(),
            message: format!("`{key}` is no longer declared by any module: remove its line"),
        });
    }
    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn khoa_moi_va_khoa_thua_deu_bi_bao() {
        let text = "const A: CrossTenant = CrossTenant::new(\"notes.sweep\", \"Sweep.\");\n\
                    const B: CrossTenant =\n    CrossTenant::new(\n        \"notes.platform\",\n        \"Mail.\",\n    );\n\
                    #[cfg(test)]\nmod tests {\n    const C: CrossTenant = CrossTenant::new(\"notes.test\", \"x\");\n}\n";
        let found = keys("modules/notes/src/lib.rs", text);
        assert_eq!(
            found,
            [
                ("notes.sweep".to_owned(), "modules/notes/src/lib.rs:1".to_owned()),
                ("notes.platform".to_owned(), "modules/notes/src/lib.rs:3".to_owned()),
            ]
        );
        let list = listed("# chú thích\nnotes.sweep\nnotes.gone # cũ\n");
        let violations = compare(&list, &found);
        let locations: Vec<&str> = violations.iter().map(|v| v.location.as_str()).collect();
        assert_eq!(locations, ["modules/notes/src/lib.rs:3", BASELINE]);
        assert!(violations[1].message.contains("notes.gone"));
    }

    #[test]
    fn ten_khac_va_khoang_trang_cung_duoc_doc() {
        let text = "use autoxide_kernel::tenancy::CrossTenant as Why;\n\
                    const A: Why = Why::new(\"notes.a\", \"A.\");\n\
                    const B: CrossTenant = CrossTenant :: new(\"notes.b\", \"B.\");\n";
        let found: Vec<String> = keys("f.rs", text).into_iter().map(|(key, _)| key).collect();
        assert_eq!(found, ["notes.a", "notes.b"]);
    }

    #[test]
    fn danh_sach_khop_thi_sach() {
        let found = vec![("notes.sweep".to_owned(), "f:1".to_owned())];
        assert!(compare(&listed("notes.sweep\n"), &found).is_empty());
    }
}
