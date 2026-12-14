//! Tên và item đọc được từ dãy token: định danh, tên khai, câu `use`, khối `impl`, `macro_rules!`, lời gọi macro.

use std::collections::BTreeSet;

use super::tree::Tree;
use crate::rust_tokens::Token;

/// Từ khoá không thể là tên item, biến hay macro (trừ dạng `r#…`, đã bỏ tiền tố khi đọc): không cần so.
const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "_",
];

/// Định danh (trừ từ khoá) trong `token`; với chuỗi, mọi chữ dạng định danh trong nó (`format!("{x}")` nhắc `x`).
pub fn add_names(token: &str, into: &mut BTreeSet<String>) {
    let token = token.strip_prefix("r#").unwrap_or(token);
    let is_word_start = |c: char| c.is_alphabetic() || c == '_';
    if token.starts_with(is_word_start) && token.chars().all(|c| c.is_alphanumeric() || c == '_') {
        if !KEYWORDS.contains(&token) {
            into.insert(token.to_owned());
        }
        return;
    }
    if string_value(token).is_none() {
        return;
    }
    let mut word = String::new();
    for c in token.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            if word.starts_with(is_word_start) && !KEYWORDS.contains(&word.as_str()) {
                into.insert(std::mem::take(&mut word));
            }
            word.clear();
        }
    }
}

/// Tên trong dãy token: [`add_names`] của từng token, cộng trường đánh số (`.0` → `".0"`).
pub fn names_of<'t>(tokens: impl IntoIterator<Item = &'t Token>, into: &mut BTreeSet<String>) {
    let mut after_dot = false;
    for token in tokens {
        if after_dot && token.text.chars().all(|c| c.is_ascii_digit()) {
            into.insert(format!(".{}", token.text));
        }
        add_names(&token.text, into);
        after_dot = token.text == ".";
    }
}

/// Nội dung của chuỗi thường hay chuỗi thô (`"x"`, `r#"x"#`); `None` với token khác.
pub fn string_value(token: &str) -> Option<&str> {
    let body = token.trim_start_matches(['r', 'b', 'c']).trim_matches('#');
    body.strip_prefix('"')?.strip_suffix('"')
}

/// Tên mà câu `use` (token từ `use` tới `;`) đưa vào phạm vi: đoạn cuối của mỗi đường dẫn, hay tên sau `as`;
/// `self` trong `a::{self, …}` là `a`. `true` khi có `*` (không biết tên).
pub fn introduced(statement: &[Token]) -> (BTreeSet<String>, bool) {
    let text = |i: usize| statement.get(i).map_or("", |t| t.text.as_str());
    let mut names = BTreeSet::new();
    let mut glob = false;
    for i in 0..statement.len() {
        match text(i) {
            "*" => glob = true,
            "self" if text(i.wrapping_sub(1)) == "{" && text(i.wrapping_sub(2)) == "::" => {
                add_names(text(i.wrapping_sub(3)), &mut names);
            }
            word if matches!(text(i + 1), "," | "}" | ";" | "")
                && text(i.wrapping_sub(1)) != "as" =>
            {
                add_names(word, &mut names);
            }
            "as" => add_names(text(i + 1), &mut names),
            _ => {}
        }
    }
    (names, glob)
}

/// Tên khai: item (hàm, kiểu, trait, hằng, mô-đun, macro, biến thể) và trường (`a`, `.0`).
#[derive(Debug, Default, Clone)]
pub struct Declared {
    pub items: BTreeSet<String>,
    pub fields: BTreeSet<String>,
    /// Trong `items`: tên trait.
    pub traits: BTreeSet<String>,
}

/// Khối `impl` (ở đâu cũng được): tên trong kiểu `Self`, định danh trong khối, dòng đầu và cuối.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplBlock {
    /// Có `for` (cài trait) hay không (impl riêng của kiểu).
    pub of_trait: bool,
    /// Định danh trong kiểu `Self` (gồm tham số generic: thừa thì chỉ bảo thủ hơn).
    pub self_names: BTreeSet<String>,
    pub lines: (usize, usize),
    /// Vị trí (token) của `{` và `}` của thân khối.
    pub body: (usize, usize),
}

/// Item của khối `impl` riêng của kiểu (không cài trait): phương thức, hàm / hằng / kiểu liên kết.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplItem {
    /// Tên trong kiểu `Self`.
    pub types: BTreeSet<String>,
    pub name: String,
    /// Phương thức (tham số đầu là `self`): gọi được bằng `.tên`. Không thì chỉ bằng `Kiểu::tên`.
    pub has_self: bool,
    /// Vị trí token của tên.
    pub at: usize,
}

/// Tên được khai trong `[start, end)` (mọi cấp): hàm, kiểu, trait, hằng, mô-đun, macro, trường của struct / union,
/// biến thể của enum, trường đánh số của tuple struct. Bỏ item trong thân `impl` (riêng: [`impl_items`], gọi bằng
/// `.tên` / `Kiểu::tên`; cài trait: tên là của trait).
pub fn declared(tree: &Tree, start: usize, end: usize, into: &mut Declared) {
    let Declared { items: into, fields, traits } = into;
    for i in start..end {
        let in_impl = tree.parent[i].is_some_and(|open| tree.owner(open) == Some("impl"));
        if in_impl && matches!(tree.text(i), "fn" | "const" | "type") {
            continue;
        }
        match tree.text(i) {
            "fn" | "trait" | "type" | "const" | "static" | "mod" => {
                add_names(tree.text(i + 1), into);
                if tree.text(i) == "trait" {
                    add_names(tree.text(i + 1), traits);
                }
            }
            "macro_rules" if tree.text(i + 1) == "!" => add_names(tree.text(i + 2), into),
            keyword @ ("struct" | "union" | "enum") => {
                add_names(tree.text(i + 1), into);
                let Some(open) = (i + 1..end).find(|&j| {
                    tree.parent[j] == tree.parent[i] && matches!(tree.text(j), "{" | "(" | ";")
                }) else {
                    continue;
                };
                let Some(close) = tree.close[open] else { continue };
                let members = (open + 1..close).filter(|&j| tree.parent[j] == Some(open));
                if tree.text(open) == "(" {
                    let count = members.filter(|&j| tree.text(j) == ",").count() + 1;
                    fields.extend((0..count).map(|n| format!(".{n}")));
                } else if keyword == "enum" {
                    // Biến thể: định danh ngay sau `{` hay `,` (bỏ qua thuộc tính).
                    let mut expect = true;
                    for j in members {
                        match tree.text(j) {
                            "," => expect = true,
                            "#" | "[" | "]" => {}
                            text if expect => {
                                add_names(text, into);
                                expect = false;
                            }
                            _ => {}
                        }
                    }
                } else {
                    for j in members {
                        if tree.text(j + 1) == ":" {
                            add_names(tree.text(j), fields);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Tên trong các câu `use` của `[start, end)`: (`use` riêng của mô-đun, `pub` / `pub(…) use`). Thừa cũng được: mọi
/// định danh trong câu.
pub fn imports(tree: &Tree, start: usize, end: usize) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut private, mut shared) = (BTreeSet::new(), BTreeSet::new());
    for i in (start..end).filter(|&i| tree.text(i) == "use") {
        let public = match i.checked_sub(1).map(|p| tree.text(p)) {
            Some("pub") => true,
            Some(")") => i >= 2 && (0..i).rev().take(6).any(|j| tree.text(j) == "pub"),
            _ => false,
        };
        let stop = tree.item_end(i + 1).min(end);
        let into = if public { &mut shared } else { &mut private };
        names_of(&tree.tokens[i..stop], into);
    }
    (private, shared)
}

/// Khối `impl` trong `[start, end)`; `nested`: kể cả khối nằm sâu hơn cấp của `start`.
pub fn impl_blocks(tree: &Tree, start: usize, end: usize, nested: bool) -> Vec<ImplBlock> {
    let mut found = Vec::new();
    for i in start..end {
        if tree.text(i) != "impl" || (!nested && tree.parent[i] != tree.parent[start]) {
            continue;
        }
        // `impl` của item, không phải `-> impl Trait` / `x: impl Trait`.
        let before = i.checked_sub(1).map_or("", |previous| tree.text(previous));
        if !matches!(before, "" | ";" | "}" | "{" | "]" | "unsafe" | "default") {
            continue;
        }
        let Some(open) =
            (i + 1..end).find(|&j| tree.text(j) == "{" && tree.parent[j] == tree.parent[i])
        else {
            continue;
        };
        let header = &tree.tokens[i + 1..open];
        let of_trait = header.iter().any(|token| token.text == "for");
        // Kiểu `Self`: sau `for`, hay sau `impl<…>`; tới `where`.
        let mut skip = if of_trait {
            header.iter().position(|token| token.text == "for").map_or(0, |p| p + 1)
        } else if header.first().is_some_and(|token| token.text == "<") {
            let mut depth = 0i32;
            header
                .iter()
                .position(|token| {
                    depth += match token.text.as_str() {
                        "<" => 1,
                        ">" => -1,
                        _ => 0,
                    };
                    depth == 0
                })
                .map_or(0, |p| p + 1)
        } else {
            0
        };
        let mut self_names = BTreeSet::new();
        while let Some(token) = header.get(skip) {
            if token.text == "where" {
                break;
            }
            add_names(&token.text, &mut self_names);
            skip += 1;
        }
        let close = tree.close[open].unwrap_or(open);
        found.push(ImplBlock {
            of_trait,
            self_names,
            lines: (tree.tokens[tree.item_start(i)].first_line, tree.tokens[close].last_line),
            body: (open, close),
        });
    }
    found
}

/// Item của mọi khối `impl` riêng của kiểu trong file.
pub fn impl_items(tree: &Tree, blocks: &[ImplBlock]) -> Vec<ImplItem> {
    let mut found = Vec::new();
    for block in blocks.iter().filter(|block| !block.of_trait) {
        let (open, close) = block.body;
        for i in (open + 1..close).filter(|&i| tree.parent[i] == Some(open)) {
            let has_self = match tree.text(i) {
                "fn" => {
                    // Tham số đầu: tới dấu phẩy đầu tiên cùng cấp trong `( … )`.
                    let Some(params) = (i + 2..close).find(|&j| tree.text(j) == "(") else {
                        continue;
                    };
                    let end = tree.close[params].unwrap_or(params);
                    (params + 1..end)
                        .take_while(|&j| !(tree.text(j) == "," && tree.parent[j] == Some(params)))
                        .any(|j| tree.text(j) == "self")
                }
                "const" | "type" => false,
                _ => continue,
            };
            found.push(ImplItem {
                types: block.self_names.clone(),
                name: tree.text(i + 1).to_owned(),
                has_self,
                at: i + 1,
            });
        }
    }
    found
}

/// `macro_rules!` của file: (tên, token của thân).
pub fn macro_bodies(tree: &Tree) -> Vec<(String, Vec<Token>)> {
    let mut found = Vec::new();
    for i in 0..tree.tokens.len() {
        if tree.text(i) == "macro_rules" && tree.text(i + 1) == "!" {
            if let Some(close) = tree.close.get(i + 3).copied().flatten() {
                found.push((tree.text(i + 2).to_owned(), tree.tokens[i + 3..=close].to_vec()));
            }
        }
    }
    found
}

/// Dòng (đầu, cuối) của mọi lời gọi macro có tên trong `macros`: `tên!(…)`, và thuộc tính nhắc tên đó
/// (`#[tên(…)]`, `#[derive(…, Tên)]`) cùng item nó gắn vào (đầu vào của macro).
pub fn invocations(tree: &Tree, macros: &BTreeSet<String>) -> Vec<(usize, usize)> {
    let tokens = tree.tokens;
    let mut found = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        if token.text == "!" && i > 0 && macros.contains(&tokens[i - 1].text) {
            if let Some(close) = (i + 1..tokens.len().min(i + 3)).find_map(|j| tree.close[j]) {
                found.push((tokens[i - 1].first_line, tokens[close].last_line));
            }
        }
        if token.text == "#" {
            let open = if tree.text(i + 1) == "!" { i + 2 } else { i + 1 };
            let Some(close) = tree.close.get(open).copied().flatten() else { continue };
            if tokens[open..=close].iter().any(|t| macros.contains(&t.text)) {
                let end = tree.item_end(close + 1);
                let last = tokens
                    .get(end.saturating_sub(1))
                    .map_or(tokens[close].last_line, |t| t.last_line);
                found.push((token.first_line, last));
            }
        }
    }
    found
}

/// Tên macro một crate proc-macro xuất: `#[proc_macro_derive(Tên…)]`, `#[proc_macro_attribute] pub fn tên`,
/// `#[proc_macro] pub fn tên`.
pub fn exported_proc_macros(tokens: &[Token]) -> BTreeSet<String> {
    let text = |i: usize| tokens.get(i).map_or("", |token| token.text.as_str());
    let mut found = BTreeSet::new();
    for i in 0..tokens.len() {
        match text(i) {
            "proc_macro_derive" if text(i + 1) == "(" => {
                found.insert(text(i + 2).to_owned());
            }
            "proc_macro_attribute" | "proc_macro" if text(i + 1) == "]" => {
                if let Some(at) = (i..tokens.len()).find(|&j| text(j) == "fn") {
                    found.insert(text(at + 1).to_owned());
                }
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rust_tokens::spanned;

    fn with_tree<T>(source: &str, f: impl FnOnce(&Tree) -> T) -> T {
        let tokens = spanned(source).unwrap();
        f(&Tree::new(&tokens).unwrap())
    }

    #[test]
    fn ten_trong_token_chuoi_va_truong_so() {
        let mut names = BTreeSet::new();
        names_of(&spanned("let x = self.0 + y.inner; f(\"{count} items\")").unwrap(), &mut names);
        let expected = [".0", "count", "f", "inner", "items", "x", "y"];
        assert_eq!(names, expected.iter().map(|s| (*s).to_owned()).collect());
    }

    #[test]
    fn ten_khai_gom_truong_bien_the_va_tuple() {
        let names = with_tree(
            "struct S { pub a: u8, b: Vec<u8> }\nenum E { #[default] A, B(u8), C { x: u8 } }\nstruct T(u8, u8);\n\
             fn f() {}\nconst K: u8 = 1;\nmacro_rules! m { () => {} }\nimpl Default for S { fn default() -> Self { todo!() } }\n\
             impl S { fn new() -> Self { todo!() } }\ntrait Tr { fn provided(&self) {} }\n",
            |tree| {
                let mut found = Declared::default();
                declared(tree, 0, tree.tokens.len(), &mut found);
                found
            },
        );
        for name in ["S", "E", "A", "B", "C", "T", "f", "K", "m", "provided"] {
            assert!(names.items.contains(name), "{name}: {names:?}");
        }
        for name in ["a", "b", ".0", ".1"] {
            assert!(names.fields.contains(name), "{name}: {names:?}");
        }
        assert!(
            !names.items.contains("u8")
                && !names.items.contains("Vec")
                && !names.fields.contains("x")
        );
        assert!(!names.items.contains("default") && !names.items.contains("new"));
    }

    #[test]
    fn cau_use_rieng_va_chung() {
        let (private, shared) = with_tree(
            "use std::sync::Arc;\npub use crate::a::Thing;\npub(crate) use b::{c, d as e};\n",
            |tree| imports(tree, 0, tree.tokens.len()),
        );
        assert!(private.contains("Arc") && !private.contains("Thing"));
        assert!(shared.contains("Thing") && shared.contains("c") && shared.contains("e"));
    }

    #[test]
    fn ten_cau_use_dua_vao() {
        let (names, glob) =
            introduced(&spanned("use a::b::{c, d as e, f::{self, g}, h::*};").unwrap());
        assert_eq!(names, ["c", "e", "f", "g"].iter().map(|s| (*s).to_owned()).collect());
        assert!(glob);
        let (single, glob) = introduced(&spanned("use crate::db::Thing;").unwrap());
        assert_eq!(single, ["Thing".to_owned()].into());
        assert!(!glob);
    }

    #[test]
    fn khoi_impl_va_impl_trong_kieu() {
        let blocks = with_tree(
            "impl From<Raw> for Error { fn from(raw: Raw) -> Self { todo!() } }\nimpl<T> Store<T> { fn peek(&self) {} }\n\
             fn a() -> impl Fn() { || {} }\nfn b(x: impl Into<u8>) {}\n",
            |tree| impl_blocks(tree, 0, tree.tokens.len(), true),
        );
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].of_trait && blocks[0].self_names.contains("Error"));
        assert!(!blocks[0].self_names.contains("Raw"));
        let found = with_tree(
            "impl<T> Store<T> {\n    pub fn peek(&self) {}\n    fn make(x: u8, s: Self) -> Self { s }\n    const N: u8 = 1;\n}\n\
             impl Tr for Store<u8> { fn provided(&self) {} }\n",
            |tree| items_of(tree),
        );
        let summary: Vec<(&str, bool)> =
            found.iter().map(|item| (item.name.as_str(), item.has_self)).collect();
        assert_eq!(summary, [("peek", true), ("make", false), ("N", false)]);
        assert!(found.iter().all(|item| item.types.contains("Store")));
        assert!(!blocks[1].of_trait && blocks[1].self_names.contains("Store"));
        assert_eq!(blocks[1].lines, (2, 2));
    }

    fn items_of(tree: &Tree) -> Vec<ImplItem> {
        impl_items(tree, &impl_blocks(tree, 0, tree.tokens.len(), true))
    }

    #[test]
    fn macro_rules_loi_goi_macro_va_macro_xuat() {
        let source = "macro_rules! call { () => { helper() } }\nfn a() {\n    call!(\n        x\n    );\n}\n\
                      #[derive(Debug, Record)]\nstruct S {\n    a: u8,\n}\nfn b() {}\n";
        let (found, calls) = with_tree(source, |tree| {
            let wanted: BTreeSet<String> = ["call".to_owned(), "Record".to_owned()].into();
            (macro_bodies(tree), invocations(tree, &wanted))
        });
        assert_eq!(found.len(), 1);
        assert!(found[0].1.iter().any(|token| token.text == "helper"));
        assert_eq!(calls, [(3, 5), (7, 10)]);
        let exported = exported_proc_macros(
            &spanned(
                "#[proc_macro_derive(Record, attributes(record))]\npub fn record(i: T) {}\n\
                 #[proc_macro_attribute]\npub fn endpoint(a: T) {}\n",
            )
            .unwrap(),
        );
        assert_eq!(exported, ["Record".to_owned(), "endpoint".to_owned()].into());
    }
}
