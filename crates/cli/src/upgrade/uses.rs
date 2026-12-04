//! Câu `use`: tìm, trải phẳng (`use a::{b, c::{d as e}}` → `a::b`, `a::c::d as e`), đổi theo bảng và viết lại.
//! Câu không có đường dẫn nào đổi thì giữ nguyên từng byte.

use crate::source::is_ident_byte;

use super::paths::{Rule, map};

/// Một mục đã trải phẳng của câu `use`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) path: Vec<String>,
    pub(crate) alias: Option<String>,
    /// `a::b::*`: `path` là `a::b`.
    pub(crate) glob: bool,
}

impl Item {
    /// Tên mà mục này đưa vào phạm vi (`None` với `*`).
    pub(crate) fn name(&self) -> Option<&str> {
        if self.glob {
            return None;
        }
        self.alias.as_deref().or_else(|| self.path.last().map(String::as_str))
    }
}

/// Một câu `use` trong file.
#[derive(Debug)]
pub(crate) struct UseStatement {
    /// Từ đầu dòng (sau thụt lề) tới hết `;`.
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// `pub `, `pub(crate) ` hay rỗng.
    pub(crate) visibility: String,
    pub(crate) indent: String,
    pub(crate) items: Vec<Item>,
}

/// Mọi câu `use` (mọi cấp thụt lề), tìm trên bản `code` đã che comment và chuỗi.
pub(crate) fn statements(code: &str) -> Vec<UseStatement> {
    let mut found = Vec::new();
    let mut line_start = 0;
    while line_start < code.len() {
        let line_end = code[line_start..].find('\n').map_or(code.len(), |at| line_start + at);
        let line = &code[line_start..line_end];
        let trimmed = line.trim_start();
        let indent = &line[..line.len() - trimmed.len()];
        let visibility = ["use ", "pub use ", "pub(crate) use ", "pub(super) use "]
            .into_iter()
            .find(|prefix| trimmed.starts_with(prefix))
            .map(|prefix| prefix.trim_end_matches("use ").to_owned());
        let mut next = line_end + 1;
        if let Some(visibility) = visibility {
            let start = line_start + indent.len();
            let body = start + visibility.len() + "use ".len();
            if let Some(semicolon) = code[body..].find(';') {
                let end = body + semicolon + 1;
                if let Some(items) = parse_tree(&code[body..end - 1]) {
                    found.push(UseStatement {
                        start,
                        end,
                        visibility,
                        indent: indent.to_owned(),
                        items,
                    });
                }
                next = next.max(end);
            }
        }
        line_start = next;
    }
    found
}

#[derive(Debug, PartialEq)]
enum Token {
    Ident(String),
    Colons,
    Open,
    Close,
    Comma,
    Star,
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte.is_ascii_whitespace() {
            at += 1;
        } else if is_ident_byte(byte) || byte == b'#' {
            // `r#type` được viết như tên thường.
            let start = at;
            while at < bytes.len() && (is_ident_byte(bytes[at]) || bytes[at] == b'#') {
                at += 1;
            }
            out.push(Token::Ident(text[start..at].to_owned()));
        } else if text[at..].starts_with("::") {
            out.push(Token::Colons);
            at += 2;
        } else {
            out.push(match byte {
                b'{' => Token::Open,
                b'}' => Token::Close,
                b',' => Token::Comma,
                b'*' => Token::Star,
                _ => return None,
            });
            at += 1;
        }
    }
    Some(out)
}

/// Trải phẳng thân câu `use` (phần sau `use`, không có `;`). `None`: cú pháp lạ, không đụng tới.
pub(crate) fn parse_tree(text: &str) -> Option<Vec<Item>> {
    let tokens = tokens(text)?;
    let mut at = 0;
    let mut items = Vec::new();
    tree(&tokens, &mut at, &[], &mut items)?;
    (at == tokens.len()).then_some(items)
}

fn tree(tokens: &[Token], at: &mut usize, prefix: &[String], out: &mut Vec<Item>) -> Option<()> {
    let mut path = prefix.to_vec();
    loop {
        match tokens.get(*at)? {
            Token::Open => {
                *at += 1;
                loop {
                    if tokens.get(*at) == Some(&Token::Close) {
                        *at += 1;
                        return Some(());
                    }
                    tree(tokens, at, &path, out)?;
                    match tokens.get(*at)? {
                        Token::Comma => *at += 1,
                        Token::Close => {}
                        _ => return None,
                    }
                }
            }
            Token::Star => {
                *at += 1;
                out.push(Item { path, alias: None, glob: true });
                return Some(());
            }
            Token::Ident(name) => {
                *at += 1;
                if name != "self" {
                    path.push(name.clone());
                }
                match tokens.get(*at) {
                    Some(Token::Colons) => *at += 1,
                    Some(Token::Ident(word)) if word == "as" => {
                        let Some(Token::Ident(alias)) = tokens.get(*at + 1) else {
                            return None;
                        };
                        *at += 2;
                        out.push(Item { path, alias: Some(alias.clone()), glob: false });
                        return Some(());
                    }
                    _ => {
                        out.push(Item { path, alias: None, glob: false });
                        return Some(());
                    }
                }
            }
            _ => return None,
        }
    }
}

/// Viết các mục thành câu `use`, gom theo đường dẫn cha, giữ thứ tự xuất hiện. `cargo fmt` sắp lại sau.
pub(crate) fn render(visibility: &str, indent: &str, items: &[Item]) -> String {
    let mut groups: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    for item in items {
        let (parent, leaf) = if item.glob {
            (item.path.clone(), "*".to_owned())
        } else {
            let Some((last, parent)) = item.path.split_last() else {
                continue;
            };
            let leaf = match &item.alias {
                Some(alias) => format!("{last} as {alias}"),
                None => last.clone(),
            };
            (parent.to_vec(), leaf)
        };
        match groups.iter_mut().find(|(known, _)| *known == parent) {
            Some((_, leaves)) => {
                if !leaves.contains(&leaf) {
                    leaves.push(leaf);
                }
            }
            None => groups.push((parent, vec![leaf])),
        }
    }
    let lines: Vec<String> = groups
        .into_iter()
        .map(|(parent, leaves)| {
            let tail = if leaves.len() == 1 {
                leaves[0].clone()
            } else {
                format!("{{{}}}", leaves.join(", "))
            };
            if parent.is_empty() {
                format!("{visibility}use {tail};")
            } else {
                format!("{visibility}use {}::{tail};", parent.join("::"))
            }
        })
        .collect();
    lines.join(&format!("\n{indent}"))
}

/// Kết quả đổi một câu `use`.
pub(crate) struct Rewritten {
    pub(crate) text: String,
    /// (tên cũ, tên mới) khi mục đổi tên ở đoạn cuối và không có `as`: code dùng tên ngắn phải đổi theo.
    pub(crate) renames: Vec<(String, String)>,
}

/// Đổi một câu theo luật. `None`: không mục nào đổi. `taken`: tên đã có trong phạm vi từ câu khác (mục đổi xong
/// trùng tên đó thì bỏ, tránh lỗi "defined multiple times").
pub(crate) fn rewrite(
    statement: &UseStatement,
    rules: &[Rule],
    taken: &[String],
) -> Option<Rewritten> {
    let mut changed = false;
    let mut items = Vec::new();
    let mut renames = Vec::new();
    for item in &statement.items {
        let Some(mapped) = map(rules, &item.path) else {
            items.push(item.clone());
            continue;
        };
        changed = true;
        let new = Item { path: mapped.path, alias: item.alias.clone(), glob: item.glob };
        if !item.glob
            && item.alias.is_none()
            && mapped.matched == item.path.len()
            && let (Some(old), Some(fresh)) = (item.path.last(), new.path.last())
            && old != fresh
        {
            renames.push((old.clone(), fresh.clone()));
        }
        if new.name().is_some_and(|name| taken.iter().any(|known| known == name))
            || items.contains(&new)
        {
            continue;
        }
        items.push(new);
    }
    if !changed {
        return None;
    }
    let text = if items.is_empty() {
        String::new()
    } else {
        render(&statement.visibility, &statement.indent, &items)
    };
    Some(Rewritten { text, renames })
}

#[cfg(test)]
mod tests {
    use super::super::paths::rules;
    use super::*;

    fn flat(text: &str) -> Vec<String> {
        parse_tree(text)
            .unwrap()
            .iter()
            .map(|item| {
                let mut path = item.path.join("::");
                if item.glob {
                    path.push_str("::*");
                }
                if let Some(alias) = &item.alias {
                    path = format!("{path} as {alias}");
                }
                path
            })
            .collect()
    }

    #[test]
    fn trai_phang_cay_use() {
        assert_eq!(
            flat("a::{b, c::{self, d as e}, f::*}"),
            ["a::b", "a::c", "a::c::d as e", "a::f::*"]
        );
        assert_eq!(flat("serde_json"), ["serde_json"]);
        assert_eq!(flat("crate::x::{\n    A,\n    B,\n}"), ["crate::x::A", "crate::x::B"]);
    }

    #[test]
    fn viet_lai_cau_use_va_ghi_ten_doi() {
        let code =
            "use axum::extract::{Path, State};\nuse utoipa::ToSchema;\nuse serde::Serialize;\n";
        let found = statements(code);
        assert_eq!(found.len(), 3);
        let rules = rules(&[]);
        let first = rewrite(&found[0], &rules, &[]).unwrap();
        assert_eq!(first.text, "use autoxide_kernel::http::{Path, State};");
        assert!(first.renames.is_empty());
        let second = rewrite(&found[1], &rules, &[]).unwrap();
        assert_eq!(second.text, "use autoxide_kernel::http::Schema;");
        assert_eq!(second.renames, [("ToSchema".to_owned(), "Schema".to_owned())]);
        assert!(rewrite(&found[2], &rules, &[]).is_none());
    }

    #[test]
    fn bo_muc_trung_ten_da_co() {
        let code = "use jiff::SignedDuration;\n";
        let found = statements(code);
        let rewritten = rewrite(&found[0], &rules(&[]), &["Duration".to_owned()]).unwrap();
        assert_eq!(rewritten.text, "");
    }
}
