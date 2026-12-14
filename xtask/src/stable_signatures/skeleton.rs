//! "Khung" của một file Rust: mọi token trừ comment và thân hàm. Hai bản của một file cùng khung thì thay đổi chỉ nằm
//! trong thân hàm hay comment — không thể đổi rustdoc JSON mà `stable-signatures` đọc (chữ ký, item đi tới được,
//! `pub use`, `impl`, thuộc tính). Gate nhanh dựa vào đó để bỏ bước này (xem `modules::needed`).
//!
//! Bảo thủ: không chắc thì coi như khung đổi (gate chạy bước kiểm). Cụ thể:
//! - không tách được token (chuỗi, comment chưa đóng) → `None`;
//! - thân hàm chứa `impl`, `macro_rules` hay gọi macro ngoài [`EXPRESSION_MACROS`] (item khai trong thân hàm — kể cả
//!   do macro sinh — vẫn có hiệu lực ngoài nó) → giữ nguyên thân;
//! - lời gọi macro ngoài thân hàm (`macro_rules! x { … }`, `thing! { … }`) → giữ nguyên, không bỏ thân hàm bên trong;
//! - gặp `{` khi còn trong `<…>` của chữ ký (generic hằng `Foo<{ N }>`), hay `>` không đóng `<` nào → `None`.
//!
//! Comment kể cả `///` bị bỏ: nội dung tài liệu không nằm trong thứ bước kiểm xét; `#[doc(hidden)]` là thuộc tính nên
//! vẫn ở trong khung.

/// Tách `source` thành token đủ để so khung: bỏ khoảng trắng và comment, giữ chuỗi / ký tự nguyên văn. Ranh giới token
/// không cần đúng như rustc — hai bản được tách cùng một cách — chỉ cần nhận đúng comment, chuỗi, ký tự và dấu ngoặc.
pub fn tokens(source: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let next = chars.get(i + 1).copied();
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && next == Some('/') {
            while chars.get(i).is_some_and(|&c| c != '\n') {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            i = block_comment_end(&chars, i)?;
        } else if c == '"' {
            let end = string_end(&chars, i + 1)?;
            tokens.push(chars[i..end].iter().collect());
            i = end;
        } else if c == '\'' {
            let end = quote_end(&chars, i);
            tokens.push(chars[i..end].iter().collect());
            i = end;
        } else if c.is_alphanumeric() || c == '_' {
            let start = i;
            while chars.get(i).is_some_and(|&c| c.is_alphanumeric() || c == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            i = literal_after_prefix(&chars, &word, i)?;
            tokens.push(chars[start..i].iter().collect());
        } else {
            let pair = next.map(|next| [c, next]);
            if matches!(pair, Some(['-', '>'] | ['=', '>'] | [':', ':'])) {
                tokens.push(chars[i..i + 2].iter().collect());
                i += 2;
            } else {
                tokens.push(c.to_string());
                i += 1;
            }
        }
    }
    Some(tokens)
}

/// Vị trí ngay sau comment khối bắt đầu ở `start` (comment khối của Rust lồng được). `None`: chưa đóng.
fn block_comment_end(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = start;
    loop {
        match (chars.get(i)?, chars.get(i + 1)) {
            ('/', Some('*')) => {
                depth += 1;
                i += 2;
            }
            ('*', Some('/')) => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
}

/// Vị trí ngay sau dấu `"` đóng của chuỗi thường có nội dung bắt đầu ở `start`. `None`: chưa đóng.
fn string_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start;
    loop {
        match chars.get(i)? {
            '\\' => i += 2,
            '"' => return Some(i + 1),
            _ => i += 1,
        }
    }
}

/// Ký tự (`'x'`, `'\n'`, `'\u{1F600}'`) hay lifetime / nhãn (`'a`) bắt đầu ở `start`; trả vị trí ngay sau nó.
fn quote_end(chars: &[char], start: usize) -> usize {
    let mut i = start + 1;
    if chars.get(i) == Some(&'\\') {
        // Ký tự thoát: tới dấu `'` đóng.
        i += 2;
        while chars.get(i).is_some_and(|&c| c != '\'') {
            i += 1;
        }
        return (i + 1).min(chars.len());
    }
    if chars.get(i + 1) == Some(&'\'') {
        return i + 2;
    }
    while chars.get(i).is_some_and(|&c| c.is_alphanumeric() || c == '_') {
        i += 1;
    }
    i
}

/// `word` vừa đọc tới `end` có thể là tiền tố của chuỗi / ký tự (`b"…"`, `r#"…"#`, `br"…"`, `c"…"`, `b'x'`) hay định
/// danh thô (`r#type`): trả vị trí ngay sau cả literal; không phải thì trả `end`. `None`: chuỗi chưa đóng.
fn literal_after_prefix(chars: &[char], word: &str, end: usize) -> Option<usize> {
    let next = chars.get(end).copied();
    match (word, next) {
        ("b" | "c", Some('"')) => string_end(chars, end + 1),
        ("b", Some('\'')) => Some(quote_end(chars, end)),
        ("r" | "br" | "cr", Some('"' | '#')) => {
            let mut i = end;
            let mut hashes = 0;
            while chars.get(i) == Some(&'#') {
                hashes += 1;
                i += 1;
            }
            if chars.get(i) != Some(&'"') {
                // `r#type`: định danh thô, phần tên đọc tiếp như định danh.
                while chars.get(i).is_some_and(|&c| c.is_alphanumeric() || c == '_') {
                    i += 1;
                }
                return Some(i);
            }
            i += 1;
            loop {
                if chars.get(i)? == &'"'
                    && (1..=hashes).all(|offset| chars.get(i + offset) == Some(&'#'))
                {
                    return Some(i + 1 + hashes);
                }
                i += 1;
            }
        }
        _ => Some(end),
    }
}

/// Khung của dãy token: thân mỗi `fn` thay bằng `{}` (trừ các trường hợp ở đầu file). `None`: không chắc.
pub fn skeleton(tokens: &[String]) -> Option<Vec<String>> {
    // Tên macro khai ngay trong file (`macro_rules! error { … }`) thắng danh sách macro biểu thức: nó sinh được item.
    let local_macros: Vec<&str> = tokens
        .windows(3)
        .filter(|w| w[0] == "macro_rules" && w[1] == "!")
        .map(|w| w[2].as_str())
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while let Some(token) = tokens.get(i) {
        // Lời gọi macro: `tên ! (…)`, `tên ! {…}`, `macro_rules ! tên {…}` — giữ nguyên cả nhóm.
        if token == "!" && out.last().is_some_and(|last| is_ident(last)) {
            let mut open = i + 1;
            if tokens.get(open).is_some_and(|name| is_ident(name)) {
                open += 1;
            }
            if tokens.get(open).is_some_and(|t| is_open(t)) {
                let close = matching(tokens, open)?;
                out.extend_from_slice(&tokens[i..=close]);
                i = close + 1;
                continue;
            }
        }
        if token == "fn" && tokens.get(i + 1).is_some_and(|name| is_ident(name)) {
            let (body_open, angle) = signature_end(tokens, i)?;
            let Some(body_open) = body_open else {
                // Khai báo không thân (`fn f(&self);` trong trait): chép tới hết `;`.
                let end = tokens[i..].iter().position(|t| t == ";")? + i;
                out.extend_from_slice(&tokens[i..=end]);
                i = end + 1;
                continue;
            };
            if angle != 0 {
                return None;
            }
            let close = matching(tokens, body_open)?;
            let body = &tokens[body_open + 1..close];
            out.extend_from_slice(&tokens[i..=body_open]);
            if may_declare_items(body, &local_macros) {
                out.extend_from_slice(body);
            }
            out.push("}".to_owned());
            i = close + 1;
            continue;
        }
        out.push(token.clone());
        i += 1;
    }
    Some(out)
}

/// Từ `fn` ở `start`: vị trí `{` mở thân (`None` nếu gặp `;` trước — không thân) và độ sâu `<…>` lúc đó. `None`
/// ngoài cùng: hết file mà chưa thấy.
fn signature_end(tokens: &[String], start: usize) -> Option<(Option<usize>, i32)> {
    let (mut round, mut square, mut angle) = (0i32, 0i32, 0i32);
    for (offset, token) in tokens[start..].iter().enumerate() {
        match token.as_str() {
            "(" => round += 1,
            ")" => round -= 1,
            "[" => square += 1,
            "]" => square -= 1,
            "<" => angle += 1,
            ">" => {
                angle -= 1;
                // `>` không đóng `<` nào (phép so sánh trong độ dài mảng): không đọc chắc được nữa.
                if angle < 0 {
                    return None;
                }
            }
            ";" if round == 0 && square == 0 => return Some((None, angle)),
            "{" if round == 0 && square == 0 => return Some((Some(start + offset), angle)),
            _ => {}
        }
    }
    None
}

/// Macro chỉ sinh biểu thức / câu lệnh, không sinh item: gọi trong thân hàm không đổi gì ngoài thân hàm. Macro khác
/// (của workspace, của thư viện) có thể sinh `impl` có hiệu lực ngoài hàm — thân hàm gọi chúng được giữ nguyên.
const EXPRESSION_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "column",
    "concat",
    "debug",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "debug_span",
    "env",
    "error",
    "error_span",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "info",
    "info_span",
    "json",
    "line",
    "matches",
    "module_path",
    "option_env",
    "panic",
    "span",
    "stringify",
    "todo",
    "trace",
    "trace_span",
    "unimplemented",
    "unreachable",
    "vec",
    "warn",
    "warn_span",
    "write",
    "writeln",
];

/// Từ khoá đứng trước `!` mà không phải tên macro (`if !(a)`, `return !ok`).
const KEYWORDS_BEFORE_NOT: &[&str] =
    &["if", "while", "return", "match", "in", "break", "else", "yield"];

/// Thân hàm có thể khai item có hiệu lực ngoài hàm: chứa `impl`, `macro_rules`, thuộc tính (`#[derive]`, macro
/// thuộc tính sinh được `impl`), hay gọi macro ngoài [`EXPRESSION_MACROS`] hoặc trùng tên macro khai trong file.
fn may_declare_items(body: &[String], local_macros: &[&str]) -> bool {
    body.iter().enumerate().any(|(index, token)| {
        if token == "impl" || token == "macro_rules" {
            return true;
        }
        if token == "#" && body.get(index + 1).is_some_and(|next| next == "[") {
            return true;
        }
        let name = index.checked_sub(1).and_then(|before| body.get(before));
        token == "!"
            && body.get(index + 1).is_some_and(|next| is_open(next))
            && name.is_some_and(|name| {
                is_ident(name)
                    && (!EXPRESSION_MACROS.contains(&name.as_str())
                        || local_macros.contains(&name.as_str()))
                    && !KEYWORDS_BEFORE_NOT.contains(&name.as_str())
            })
    })
}

/// Vị trí dấu đóng khớp với dấu mở ở `open`. `None`: không khớp.
fn matching(tokens: &[String], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (offset, token) in tokens[open..].iter().enumerate() {
        if is_open(token) {
            depth += 1;
        } else if matches!(token.as_str(), ")" | "]" | "}") {
            depth -= 1;
            if depth == 0 {
                return Some(open + offset);
            }
        }
    }
    None
}

fn is_open(token: &str) -> bool {
    matches!(token, "(" | "[" | "{")
}

fn is_ident(token: &str) -> bool {
    token.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
}

/// Hai bản của một file Rust chỉ khác nhau ở thân hàm hay comment.
pub fn same_skeleton(old: &str, new: &str) -> bool {
    let shape = |source: &str| tokens(source).and_then(|tokens| skeleton(&tokens));
    match (shape(old), shape(new)) {
        (Some(old), Some(new)) => old == new,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
/// Tài liệu.
pub struct Item { pub id: u32 }

impl Item {
    /// Tạo.
    pub fn new(id: u32) -> Self {
        let text = "}{"; // dấu ngoặc trong chuỗi không tính
        Self { id }
    }
}

pub trait Store {
    fn get(&self, id: u32) -> Option<Item>;
    fn count(&self) -> usize { 0 }
}
"#;

    #[test]
    fn chi_doi_than_ham_hay_comment_thi_cung_khung() {
        let body = BASE.replace("Self { id }", "let _ = text; Self { id: id + 1 }");
        assert!(same_skeleton(BASE, &body));
        let comment = BASE
            .replace("/// Tạo.", "/// Tạo một item.\n    // ghi chú")
            .replace("/// Tài liệu.", "");
        assert!(same_skeleton(BASE, &comment));
        let default_body = BASE.replace("{ 0 }", "{ 1 + 1 }");
        assert!(same_skeleton(BASE, &default_body));
        let block = BASE.replace("{ 0 }", "{ /* } */ 0 }");
        assert!(same_skeleton(BASE, &block));
        assert!(same_skeleton(BASE, &BASE.replace("\"}{\"", "r#\"}\"#")));
    }

    #[test]
    fn doi_chu_ky_item_thuoc_tinh_thi_khac_khung() {
        for (from, to) in [
            ("pub fn new(id: u32)", "pub fn new(id: u64)"),
            ("-> Self {", "-> Item {"),
            ("pub id: u32", "pub id: u64"),
            ("pub struct Item", "pub(crate) struct Item"),
            ("fn get(&self, id: u32)", "fn get(&mut self, id: u32)"),
            ("fn count(&self) -> usize", "fn count(&self) -> u64"),
            ("pub trait Store {", "pub trait Store {\n    fn extra(&self);"),
            ("pub struct Item", "#[doc(hidden)]\npub struct Item"),
            ("/// Tài liệu.", "pub use crate::other::Thing;"),
            ("/// Tài liệu.", "impl Default for Item { fn default() -> Self { Self { id: 0 } } }"),
        ] {
            assert!(BASE.contains(from), "{from}");
            assert!(!same_skeleton(BASE, &BASE.replace(from, to)), "{from} → {to}");
        }
    }

    #[test]
    fn item_trong_than_ham_va_macro_duoc_giu_nguyen() {
        // `impl` khai trong thân hàm có hiệu lực ngoài hàm: đổi nó là đổi khung.
        let with_impl = BASE.replace(
            "Self { id }",
            "impl Clone for Item { fn clone(&self) -> Self { todo!() } } Self { id }",
        );
        assert!(!same_skeleton(BASE, &with_impl));
        let source = "macro_rules! make { () => { pub fn made() -> u8 { 1 } }; }";
        assert!(!same_skeleton(source, &source.replace("{ 1 }", "{ 2 }")));
        // Macro ngoài danh sách gọi trong thân hàm có thể sinh `impl`: giữ thân, đổi thân là đổi khung.
        let custom = "fn f() { db_values!(Item); 1 }";
        assert!(!same_skeleton(custom, &custom.replace('1', "2")));
        // Trùng tên macro biểu thức nhưng khai ngay trong file: giữ thân.
        let shadow = "macro_rules! info { () => {} } fn f() { info!(); 1 }";
        assert!(!same_skeleton(shadow, &shadow.replace('1', "2")));
        // Thuộc tính trong thân hàm (`#[derive]` sinh `impl`): giữ thân.
        let derive = "fn f() { #[derive(Clone)] struct L; 1 }";
        assert!(!same_skeleton(derive, &derive.replace('1', "2")));
        // Macro biểu thức và `if !(…)` không giữ thân.
        let plain =
            "fn f() -> String { if !(ok()) { tracing::warn!(x = 1, \"m\"); } format!(\"{}\", 1) }";
        assert!(same_skeleton(plain, &plain.replace("1)", "2)")));
        let invocation = "routes! { fn a() { 1 } }";
        assert!(!same_skeleton(invocation, &invocation.replace('1', "2")));
    }

    #[test]
    fn khong_chac_thi_khac_khung() {
        assert!(!same_skeleton("fn f() { \"chưa đóng }", "fn f() { \"chưa đóng }"));
        assert!(!same_skeleton("/* chưa đóng", "/* chưa đóng"));
        let negative = "pub fn f(x: [u8; (A > 1) as usize]) -> Foo<{ B }> { 1 }";
        assert!(!same_skeleton(negative, negative), "`>` không đóng `<` nào");
        let generic = "pub fn f() -> Foo<{ N }> { 1 }";
        assert!(!same_skeleton(generic, generic), "`{{` trong `<…>` của chữ ký");
    }

    #[test]
    fn tach_token_ky_tu_lifetime_va_chuoi_tho() {
        let found = tokens("fn f<'a>(x: &'a str) -> char { let _ = b'}'; '{' } // }").unwrap();
        assert!(found.contains(&"'a".to_owned()));
        assert!(found.contains(&"'{'".to_owned()) && found.contains(&"b'}'".to_owned()));
        assert_eq!(found.last().map(String::as_str), Some("}"));
        let raw = tokens(r##"let r#type = r#"a "quoted" }"#;"##).unwrap();
        assert!(raw.contains(&"r#type".to_owned()), "{raw:?}");
        assert!(raw.contains(&r##"r#"a "quoted" }"#"##.to_owned()), "{raw:?}");
    }
}
