//! Hai luật giữ hợp đồng công khai khỏi vỡ khi lớn thêm (bước 71 G1, `docs/research/kernel-contract-1-0.md` §2.2):
//!
//! - `exhaustive`: `pub enum` và `pub struct` có trường công khai trong phần công khai (`crates/kernel/src`,
//!   `crates/testkit/src`, `modules/<tên>/src/api.rs` và `…/api/`) phải có `#[non_exhaustive]` — thêm biến thể hay
//!   trường sau này không làm vỡ code của người dùng. Kiểu đóng theo bản chất (vd `Order { Asc, Desc }`) ghi ở
//!   [`ALLOW`]: `<đường dẫn file> <Tên kiểu> # <lý do>`. Ghi theo đường dẫn file chứ không theo đường dẫn module Rust,
//!   để đổi đường dẫn công khai mà giữ file tại chỗ không làm hỏng danh sách.
//! - `deprecated-note`: `#[deprecated]` phải có `note` viết tiếng Anh (không dấu tiếng Việt) và nêu cái thay thế
//!   (có chữ "use").
//!
//! Đọc văn bản qua `source.rs` (bỏ comment, chuỗi, phần test), không phải trình biên dịch: lưới chặn lỗi vô ý.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::boundaries::Violation;
use crate::source::{Source, find_word};

pub const ALLOW: &str = "xtask/exhaustive-allow.txt";

const VIETNAMESE: &str = "àáạảãâầấậẩẫăằắặẳẵèéẹẻẽêềếệểễìíịỉĩòóọỏõôồốộổỗơờớợởỡùúụủũưừứựửữỳýỵỷỹđ\
                          ÀÁẠẢÃÂẦẤẬẨẪĂẰẮẶẲẴÈÉẸẺẼÊỀẾỆỂỄÌÍỊỈĨÒÓỌỎÕÔỒỐỘỔỖƠỜỚỢỞỠÙÚỤỦŨƯỪỨỰỬỮỲÝỴỶỸĐ";

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let allow = parse_allow(&fs::read_to_string(root.join(ALLOW)).unwrap_or_default())?;
    let mut violations = Vec::new();
    let mut used = Vec::new();
    for file in crate::lengths::rust_files(root)? {
        let in_public = in_public_scope(&file);
        let in_notes = in_public || is_package_src(&file);
        if !in_notes {
            continue;
        }
        let Ok(raw) = fs::read_to_string(root.join(&file)) else {
            continue;
        };
        if raw.contains("deprecated") {
            violations.extend(deprecated_notes(&file, &raw));
        }
        if in_public {
            for (name, line) in missing_non_exhaustive(&raw) {
                if allow.contains_key(&(file.clone(), name.clone())) {
                    used.push((file.clone(), name));
                } else {
                    violations.push(Violation {
                        rule: "exhaustive",
                        location: format!("{file}:{line}"),
                        message: format!(
                            "public `{name}` lacks `#[non_exhaustive]` (adding a variant or field later would break \
                             downstream code) and is not in {ALLOW}"
                        ),
                    });
                }
            }
        }
    }
    // Dòng cho phép không còn dùng: chỉ nhắc, không làm gate đỏ (phiên khác có thể đang đổi tên kiểu).
    for key in allow.keys().filter(|key| !used.contains(key)) {
        eprintln!(
            "warning: {ALLOW}: `{} {}` no longer needs an entry; remove the line",
            key.0, key.1
        );
    }
    Ok(violations)
}

/// Phần công khai (hợp đồng) mà luật `exhaustive` áp vào.
fn in_public_scope(file: &str) -> bool {
    if file.starts_with("crates/kernel/src/") || file.starts_with("crates/testkit/src/") {
        return !crate::source::is_test_file(file);
    }
    let Some(rest) = file.strip_prefix("modules/") else {
        return false;
    };
    let Some((_, inside)) = rest.split_once('/') else {
        return false;
    };
    inside == "src/api.rs" || inside.starts_with("src/api/")
}

/// File `src/` của kernel, testkit, app, macros hay module: nơi `#[deprecated]` được kiểm.
fn is_package_src(file: &str) -> bool {
    (file.starts_with("crates/") || file.starts_with("modules/")) && file.contains("/src/")
}

fn parse_allow(text: &str) -> Result<BTreeMap<(String, String), String>, String> {
    let mut map = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || format!("{ALLOW}:{}: expected `<file> <Type> # <reason>`", index + 1);
        let (entry, reason) = line.split_once('#').ok_or_else(bad)?;
        let mut parts = entry.split_whitespace();
        let (Some(file), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(bad());
        };
        if reason.trim().len() < 5 {
            return Err(format!("{ALLOW}:{}: give a real reason after `#`", index + 1));
        }
        map.insert((file.to_owned(), name.to_owned()), reason.trim().to_owned());
    }
    Ok(map)
}

/// `(tên kiểu, dòng)` của `pub enum` / `pub struct` có trường công khai mà thiếu `#[non_exhaustive]`.
fn missing_non_exhaustive(raw: &str) -> Vec<(String, usize)> {
    let source = Source::new(raw);
    let mut found = Vec::new();
    for keyword in ["enum", "struct"] {
        for at in find_word(&source.code, keyword) {
            let Some(name) = public_item_name(&source.code, at, keyword) else {
                continue;
            };
            if keyword == "struct" && !has_public_field(&source.code, at + keyword.len()) {
                continue;
            }
            if has_non_exhaustive(&attributes_before(&source.code, at)) {
                continue;
            }
            found.push((name, source.line_of(at)));
        }
    }
    found.sort_by_key(|(_, line)| *line);
    found
}

/// Tên kiểu nếu từ khoá ở `at` mở đầu một `pub enum` / `pub struct` (không phải `pub(crate)`).
fn public_item_name(code: &str, at: usize, keyword: &str) -> Option<String> {
    let before = code[..at].trim_end();
    if !before.ends_with("pub")
        || before[..before.len() - 3].ends_with(|c: char| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    let name: String = code[at + keyword.len()..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Struct có `pub` ở trường (cấp thứ nhất của thân `{…}` hay `(…)`), không tính `pub(crate)`.
fn has_public_field(code: &str, from: usize) -> bool {
    let rest = &code[from..];
    let Some((open, opener)) = body_start(rest) else {
        return false;
    };
    if opener == b';' {
        return false;
    }
    let closer = if opener == b'{' { b'}' } else { b')' };
    let body = &rest[open..];
    let bytes = body.as_bytes();
    // Độ sâu của `{ ( [` và của `< >` đếm riêng: `->` và `=>` không phải dấu đóng ngoặc nhọn.
    let mut depth = 0usize;
    let mut angle = 0usize;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let after_arrow = index > 0 && matches!(bytes[index - 1], b'-' | b'=');
        match byte {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => {
                if byte == closer && depth == 1 {
                    return false;
                }
                depth = depth.saturating_sub(1);
            }
            b'<' => angle += 1,
            b'>' if !after_arrow => angle = angle.saturating_sub(1),
            b'p' if depth == 1 && angle == 0 && body[index..].starts_with("pub") => {
                let boundary = index == 0 || !crate::source::is_ident_byte(bytes[index - 1]);
                let after = &body[index + 3..];
                if boundary
                    && after.starts_with(char::is_whitespace)
                    && !after.trim_start().starts_with('(')
                {
                    return true;
                }
            }
            _ => {}
        }
        index += 1;
    }
    false
}

/// Chỗ mở thân của struct sau tên: bỏ qua tham số kiểu `<…>` (có thể chứa `Fn(A) -> B`) và mệnh đề `where`.
/// `(` hay `{` hay `;` đầu tiên ở ngoài `<…>`; gặp `where` thì thân là `{` hay `;` kế tiếp.
fn body_start(rest: &str) -> Option<(usize, u8)> {
    let bytes = rest.as_bytes();
    let mut angle = 0usize;
    let mut in_where = false;
    for (index, &byte) in bytes.iter().enumerate() {
        let after_arrow = index > 0 && matches!(bytes[index - 1], b'-' | b'=');
        match byte {
            b'<' => angle += 1,
            b'>' if !after_arrow => angle = angle.saturating_sub(1),
            b'w' if angle == 0
                && !in_where
                && rest[index..].starts_with("where")
                && (index == 0 || !crate::source::is_ident_byte(bytes[index - 1]))
                && !rest[index + 5..].starts_with(|c: char| c.is_alphanumeric() || c == '_') =>
            {
                in_where = true;
            }
            b'{' | b';' if angle == 0 => return Some((index, byte)),
            b'(' if angle == 0 && !in_where => return Some((index, byte)),
            _ => {}
        }
    }
    None
}

/// Chữ của các thuộc tính (`#[…]`) liền trên dòng `at`: lùi tới khi gặp dòng kết thúc một mục khác.
fn attributes_before(code: &str, at: usize) -> String {
    let line_start = code[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut collected = String::new();
    for line in code[..line_start].lines().rev() {
        let trimmed = line.trim();
        if trimmed.ends_with('}') || trimmed.ends_with(';') || trimmed.ends_with('{') {
            break;
        }
        collected.push_str(trimmed);
        collected.push(' ');
    }
    // Thuộc tính cùng dòng (`#[non_exhaustive] pub enum X`).
    collected.push_str(&code[line_start..at]);
    collected
}

/// Có thuộc tính `#[non_exhaustive]` thật sự — `#[cfg_attr(…, non_exhaustive)]` chỉ có điều kiện nên không tính.
fn has_non_exhaustive(attributes: &str) -> bool {
    let mut rest = attributes;
    while let Some(at) = rest.find("#[") {
        let inner = rest[at + 2..].trim_start();
        if inner.starts_with("non_exhaustive") {
            let after = inner["non_exhaustive".len()..].trim_start();
            if after.starts_with(']') {
                return true;
            }
        }
        rest = &rest[at + 2..];
    }
    false
}

/// Vi phạm `deprecated-note` trong một file: `#[deprecated]` và `#[cfg_attr(…, deprecated(…))]`.
fn deprecated_notes(file: &str, raw: &str) -> Vec<Violation> {
    let source = Source::new(raw);
    let mut violations = Vec::new();
    let mut from = 0;
    while let Some(offset) = source.code[from..].find("#[") {
        let start = from + offset;
        from = start + 2;
        // Đóng `]` tìm trên bản đã che chuỗi và comment: `]` trong chuỗi không đánh lừa.
        let Some(end) = matching_bracket(&source.code, start + 1) else {
            continue;
        };
        let code_attr = &source.code[start..=end];
        if !declares_deprecated(code_attr) {
            continue;
        }
        let attribute = &source.raw[start..=end];
        let notes = note_text(attribute);
        let problem = if !code_attr.contains("note") {
            Some("has no `note`")
        } else if !contains_word(&notes, "use") {
            Some("`note` does not name the replacement (say \"use `…` instead\")")
        } else if notes.chars().any(|c| VIETNAMESE.contains(c)) {
            Some("`note` is not in English")
        } else {
            None
        };
        if let Some(problem) = problem {
            violations.push(Violation {
                rule: "deprecated-note",
                location: format!("{file}:{}", source.line_of(start)),
                message: format!("`#[deprecated]` {problem}"),
            });
        }
    }
    violations
}

/// Vị trí `]` đóng của `[` ở `open`.
fn matching_bracket(code: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, byte) in code.as_bytes()[open..].iter().enumerate() {
        match byte {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + offset);
                }
            }
            _ => {}
        }
    }
    None
}

/// Thuộc tính là `#[deprecated…]` hay `#[cfg_attr(…, deprecated…)]`.
fn declares_deprecated(attribute: &str) -> bool {
    let inner = attribute[2..].trim_start();
    let is_word_at = |text: &str| {
        text.strip_prefix("deprecated")
            .is_some_and(|after| !after.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    };
    if is_word_at(inner) {
        return true;
    }
    inner.starts_with("cfg_attr(")
        && attribute.match_indices("deprecated").any(|(at, _)| {
            let before = attribute[..at].trim_end();
            before.ends_with(',') && is_word_at(&attribute[at..])
        })
}

/// `word` đứng riêng thành một từ (không phải đoạn của "because", "used"), không phân biệt hoa thường.
fn contains_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric()).any(|piece| piece.eq_ignore_ascii_case(word))
}

/// Chữ trong các chuỗi `"…"` của attribute (phần `note = "…"`, `since = "…"`).
fn note_text(attribute: &str) -> String {
    let mut text = String::new();
    let mut inside = false;
    for c in attribute.chars() {
        if c == '"' {
            inside = !inside;
            text.push(' ');
        } else if inside {
            text.push(c);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_thieu_non_exhaustive_bi_bao() {
        let found = missing_non_exhaustive(
            "pub enum A { X }\n#[non_exhaustive]\npub enum B { X }\nenum C { X }\n",
        );
        assert_eq!(found, vec![("A".to_owned(), 1)]);
    }

    #[test]
    fn struct_chi_bi_bao_khi_co_truong_cong_khai() {
        let raw = "pub struct Open { pub a: u8 }\npub struct Closed { a: u8 }\npub struct Crate { pub(crate) a: u8 }\n\
                   pub struct Unit;\npub struct Tuple(pub u8);\npub struct Hidden(u8);\n\
                   #[derive(Debug)]\n#[non_exhaustive]\npub struct Fine { pub a: u8 }\n";
        let names: Vec<_> = missing_non_exhaustive(raw).into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, vec!["Open", "Tuple"]);
    }

    #[test]
    fn thuoc_tinh_nhieu_dong_va_phan_test_duoc_xu_ly() {
        let raw = "#[non_exhaustive]\n#[derive(\n    Debug,\n)]\npub enum A { X }\n\
                   #[cfg(test)]\nmod tests { pub enum Z { X } }\n";
        assert!(missing_non_exhaustive(raw).is_empty());
    }

    #[test]
    fn danh_sach_cho_phep_doi_hoi_ly_do() {
        assert!(parse_allow("a.rs Order # closed by nature\n").is_ok());
        assert!(parse_allow("a.rs Order\n").is_err());
        assert!(parse_allow("a.rs Order # x\n").is_err());
        assert!(parse_allow("a.rs # because reasons\n").is_err());
    }

    #[test]
    fn deprecated_can_note_nem_cai_thay_the_bang_tieng_anh() {
        let bad = |raw: &str| !deprecated_notes("f.rs", raw).is_empty();
        assert!(bad("#[deprecated]\nfn a() {}\n"));
        assert!(bad("#[deprecated(since = \"0.1.0\")]\nfn a() {}\n"));
        assert!(bad("#[deprecated(note = \"old\")]\nfn a() {}\n"));
        assert!(bad("#[deprecated(note = \"use `b` thay thế\")]\nfn a() {}\n"));
        assert!(!bad("#[deprecated(since = \"0.1.0\", note = \"use `b` instead\")]\nfn a() {}\n"));
        assert!(!bad("#[deprecated(\n    note = \"use `b`\"\n)]\nfn a() {}\n"));
        assert!(!bad("// #[deprecated]\nfn a() {}\n"));
    }

    #[test]
    fn truong_kieu_ham_va_generic_co_dau_mui_ten() {
        let found = |raw: &str| missing_non_exhaustive(raw).len();
        // `->` không làm lệch độ sâu `<>`: trường `pub` phía sau vẫn thấy.
        assert_eq!(found("pub struct A { f: fn(u8) -> u8, pub g: u8 }\n"), 1);
        assert_eq!(found("pub struct B { f: Box<dyn Fn(u8) -> u8>, pub g: u8 }\n"), 1);
        assert_eq!(found("pub struct C { pub f: Box<dyn Fn(u8) -> u8> }\n"), 1);
        // Không có `pub` thì không bị báo dù có `->`.
        assert_eq!(found("pub struct D { f: Box<dyn Fn(u8) -> u8> }\n"), 0);
        // `(` trong tham số kiểu hay `where` không bị nhầm là thân tuple struct.
        assert_eq!(found("pub struct E<F: Fn(u8)> { pub f: F }\n"), 1);
        assert_eq!(found("pub struct F<T> where T: Fn(u8) -> u8 { pub f: T }\n"), 1);
        assert_eq!(found("pub struct G<T>(T);\n"), 0);
    }

    #[test]
    fn cfg_attr_non_exhaustive_khong_tinh() {
        assert_eq!(
            missing_non_exhaustive("#[cfg_attr(docsrs, non_exhaustive)]\npub enum A { X }\n").len(),
            1
        );
        assert!(missing_non_exhaustive("#[non_exhaustive ]\npub enum A { X }\n").is_empty());
    }

    #[test]
    fn deprecated_kiem_tu_use_va_nhan_cfg_attr() {
        let bad = |raw: &str| !deprecated_notes("f.rs", raw).is_empty();
        assert!(bad("#[deprecated(note = \"because it is old\")]\nfn a() {}\n"));
        assert!(bad("#[deprecated(note = \"it was used before\")]\nfn a() {}\n"));
        assert!(!bad("#[deprecated(note = \"Use `b` instead\")]\nfn a() {}\n"));
        assert!(bad("#[cfg_attr(feature = \"x\", deprecated(note = \"old\"))]\nfn a() {}\n"));
        assert!(!bad("#[cfg_attr(feature = \"x\", deprecated(note = \"use `b`\"))]\nfn a() {}\n"));
        assert!(!bad("#[cfg_attr(feature = \"x\", derive(Debug))]\nstruct A;\n"));
    }
}
