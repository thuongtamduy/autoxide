//! Luật `test-needle`: khẳng định "không chứa" (`!text.contains("…")`) không tìm một chuỗi ngắn chỉ gồm chữ số hex và dấu `-`.
//!
//! Dữ liệu của test đầy ID ngẫu nhiên (UUID, mã băm, token): "4242" hay "ada" có lúc nằm sẵn trong một ID, test đỏ mà không có gì lộ. Với
//! chuỗi bốn chữ số thì mỗi UUID trúng khoảng một lần trong hai nghìn, và một câu trả lời có hàng chục ID. Tìm thứ một ID không thể chứa:
//! chữ ngoài a–f, dấu cách, `=`, `:`, hay một chuỗi dài.
//!
//! Chỉ bắt chuỗi viết thẳng trong mã; chuỗi dựng lúc chạy thì người viết tự thấy.

use std::fs;
use std::path::Path;

use crate::boundaries::Violation;

pub const RULE: &str = "test-needle";

/// Từ chừng này ký tự hex trở lên thì trùng ngẫu nhiên không còn đáng kể.
const LONG_ENOUGH: usize = 9;

const CALL: &str = ".contains(\"";

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for file in crate::lengths::rust_files(root)? {
        let text = fs::read_to_string(root.join(&file))
            .map_err(|error| format!("cannot read {file}: {error}"))?;
        violations.extend(find(&text).into_iter().map(|(line, needle)| Violation {
            rule: RULE,
            location: format!("{file}:{line}"),
            message: format!(
                "`!….contains(\"{needle}\")` also fails when a random id contains `{needle}`"
            ),
        }));
    }
    Ok(violations)
}

/// Dòng và chuỗi tìm của mỗi chỗ vi phạm.
fn find(text: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices(CALL) {
        let rest = &text[at + CALL.len()..];
        let Some((needle, after)) = rest.split_once('"') else { continue };
        let hex = |c: char| c == '-' || (c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
        let short = !needle.is_empty() && needle.len() < LONG_ENOUGH && needle.chars().all(hex);
        if short && after.starts_with(')') && is_negated(&text[..at]) {
            found.push((text[..at].matches('\n').count() + 1, needle));
        }
    }
    found
}

/// Biểu thức kết thúc ở cuối `before` có dấu `!` đứng ngay trước: đi lùi qua tên, dấu chấm, `?` và các cặp ngoặc.
fn is_negated(before: &str) -> bool {
    let mut depth = 0_usize;
    let mut chars = before.chars().rev().peekable();
    while let Some(c) = chars.next() {
        match c {
            ')' | ']' => depth += 1,
            '(' | '[' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            // `format!(…)`: dấu của tên macro, không phải phủ định.
            '!' if chars.peek().is_some_and(|c| c.is_alphanumeric() || *c == '_') => {}
            '!' => return true,
            c if c.is_alphanumeric() || c.is_whitespace() => {}
            '_' | '.' | ':' | '?' | '&' | '*' => {}
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ghép chuỗi để chính file này không bị luật bắt.
    fn call(receiver: &str, needle: &str) -> String {
        format!("fn a() {{}}\nassert!({receiver}{CALL}{needle}\"));")
    }

    #[test]
    fn bat_chuoi_hex_ngan_trong_khang_dinh_khong_chua() {
        for receiver in [
            "!body",
            "!answer.json()[\"data\"].to_string()",
            "!left\n    .text()",
            "!format!(\"{x:?}\")",
        ] {
            for needle in ["ada", "4242", "0-1"] {
                let text = call(receiver, needle);
                let line = 2 + receiver.matches('\n').count();
                assert_eq!(find(&text), [(line, needle)], "{text}");
            }
        }
    }

    #[test]
    fn bo_qua_chuoi_id_khong_the_chua_va_khang_dinh_co_chua() {
        for (receiver, needle) in [
            ("body", "4242"),
            ("!body", "ada@example.com"),
            ("!body", ":4242"),
            ("!body", "ADA"),
            ("!body", "0123456789abcdef"),
            ("!body", ""),
            ("a != body", "4242"),
            ("format!(\"{x:?}\")", "4242"),
        ] {
            assert!(find(&call(receiver, needle)).is_empty(), "{receiver} {needle}");
        }
    }
}
