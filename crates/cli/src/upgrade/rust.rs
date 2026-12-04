//! Ghép các lượt sửa cho một file `.rs`: (1) sửa trong code (thuộc tính, lời gọi, đường dẫn đầy đủ), (2) câu `use`
//! và tên ngắn đổi theo, thêm import còn thiếu, (3) liệt kê việc phải tự làm trên bản cuối.

use crate::source::{find_word, is_ident_byte, mask};

use super::edit::{Edit, Log, apply};
use super::endpoint::matching;
use super::paths::{ROOTS, Rule, map, rules};
use super::uses::{self, UseStatement};
use super::{context, endpoint, findings};

/// File `.rs` sau khi sửa.
pub(crate) struct Outcome {
    pub(crate) text: String,
    pub(crate) log: Log,
}

pub(crate) fn upgrade(raw: &str) -> Outcome {
    let mut log = Log::default();
    let code = mask(raw);
    let statements = uses::statements(&code);
    let in_use =
        |at: usize| statements.iter().any(|statement| statement.start <= at && at < statement.end);

    let mut edits = endpoint::rewrite(raw, &code, &mut log);
    edits.extend(endpoint::routes(raw, &code, &mut log));
    edits.extend(context::rewrite(raw, &code, &mut log));
    let (status_edits, extra) = status(raw, &code, &statements, &in_use, &mut log);
    edits.extend(status_edits);
    edits.extend(schema_snapshot(raw, &code, &mut log));
    let rules = rules(&extra);
    edits.extend(inline_paths(&code, &rules, &in_use, &mut log));
    let first = apply(raw, edits);

    let second = rewrite_uses(&first, &rules, &mut log);
    let code = mask(&second);
    findings::scan(&second, &code, &mut log);
    Outcome { text: second, log }
}

/// Đường dẫn đầy đủ trong code (`#[async_trait::async_trait]`, `axum::extract::Path<Uuid>`,
/// `autoxide_kernel::sync::SyncResource`) — ngoài câu `use`.
fn inline_paths(
    code: &str,
    rules: &[Rule],
    in_use: &dyn Fn(usize) -> bool,
    log: &mut Log,
) -> Vec<Edit> {
    let mut edits = Vec::new();
    for root in ROOTS {
        for at in find_word(code, root) {
            if in_use(at)
                || code[..at].ends_with("::")
                || !code[at + root.len()..].starts_with("::")
            {
                continue;
            }
            let (segments, ends) = segments(code, at);
            let Some(mapped) = map(rules, &segments) else {
                continue;
            };
            let kept = segments.len() - mapped.matched;
            let replacement = mapped.path[..mapped.path.len() - kept].join("::");
            edits.push(Edit::new(at, ends[mapped.matched - 1], &replacement));
            log.change("library or moved kernel path → kernel path");
        }
    }
    edits
}

/// Các đoạn `a::b::c` bắt đầu ở `at`, cùng vị trí cuối của từng đoạn.
fn segments(code: &str, at: usize) -> (Vec<String>, Vec<usize>) {
    let bytes = code.as_bytes();
    let (mut segments, mut ends) = (Vec::new(), Vec::new());
    let mut position = at;
    loop {
        let start = position;
        while position < bytes.len() && is_ident_byte(bytes[position]) {
            position += 1;
        }
        if start == position {
            break;
        }
        segments.push(code[start..position].to_owned());
        ends.push(position);
        if code[position..].starts_with("::")
            && bytes.get(position + 2).is_some_and(|byte| is_ident_byte(*byte))
        {
            position += 2;
        } else {
            break;
        }
    }
    (segments, ends)
}

/// `StatusCode` của axum: trong test dùng `autoxide_testkit::http::StatusCode` (và `.status()` →
/// `.status_code()`); trong handler chỉ trả `NO_CONTENT` thì thành `NoContent`; còn lại để người viết sửa.
fn status(
    raw: &str,
    code: &str,
    statements: &[UseStatement],
    in_use: &dyn Fn(usize) -> bool,
    log: &mut Log,
) -> (Vec<Edit>, Vec<Rule>) {
    let from_library = statements.iter().flat_map(|statement| &statement.items).any(|item| {
        item.alias.is_none()
            && (item.path == ["axum", "http", "StatusCode"] || item.path == ["http", "StatusCode"])
    });
    if !from_library {
        return (Vec::new(), Vec::new());
    }
    let mut edits = Vec::new();
    if !find_word(code, "autoxide_testkit").is_empty() {
        for (at, _) in code.match_indices(".status()") {
            edits.push(Edit::new(at, at + ".status()".len(), ".status_code()"));
            log.change("test response `.status()` → `.status_code()`");
        }
        let rules = vec![
            Rule::new(&["axum", "http", "StatusCode"], &["autoxide_testkit", "http", "StatusCode"]),
            Rule::new(&["http", "StatusCode"], &["autoxide_testkit", "http", "StatusCode"]),
        ];
        return (edits, rules);
    }
    let uses: Vec<usize> =
        find_word(code, "StatusCode").into_iter().filter(|at| !in_use(*at)).collect();
    let only_no_content = uses.iter().all(|at| {
        let rest = &code[at + "StatusCode".len()..];
        !rest.starts_with("::") || rest.starts_with("::NO_CONTENT")
    });
    if uses.is_empty() || !only_no_content {
        for at in uses {
            log.finding(
                raw,
                at,
                "http",
                "return `NoContent`, `Created`, `Accepted`, `Queued` or `WithStatus` instead of an axum `StatusCode`"
                    .to_owned(),
            );
        }
        return (edits, Vec::new());
    }
    for at in uses {
        let end = if code[at..].starts_with("StatusCode::NO_CONTENT") {
            at + "StatusCode::NO_CONTENT".len()
        } else {
            at + "StatusCode".len()
        };
        edits.push(Edit::new(at, end, "NoContent"));
    }
    log.change("`StatusCode::NO_CONTENT` → `NoContent`");
    let rules = vec![
        Rule::new(&["axum", "http", "StatusCode"], &["autoxide_kernel", "http", "NoContent"]),
        Rule::new(&["http", "StatusCode"], &["autoxide_kernel", "http", "NoContent"]),
    ];
    (edits, rules)
}

/// `schema_snapshot(x.write())` → `schema_snapshot(x)`: testkit nhận `&Database`.
fn schema_snapshot(raw: &str, code: &str, log: &mut Log) -> Vec<Edit> {
    let mut edits = Vec::new();
    for name in ["schema_snapshot", "schema_snapshot_where"] {
        for at in find_word(code, name) {
            let open = at + name.len();
            if code.as_bytes().get(open) != Some(&b'(') {
                continue;
            }
            let Some(close) = matching(code, open) else {
                continue;
            };
            let argument_end =
                code[open + 1..close].find(',').map_or(close, |comma| open + 1 + comma);
            let argument = raw[open + 1..argument_end].trim_end();
            for suffix in [".write()", ".read()"] {
                if let Some(kept) = argument.strip_suffix(suffix) {
                    let start = open + 1 + kept.len();
                    edits.push(Edit::new(start, start + suffix.len(), ""));
                    log.change("`schema_snapshot(database.write())` → `schema_snapshot(database)`");
                }
            }
        }
    }
    edits
}

/// Lượt hai: câu `use`, tên ngắn đổi theo (`ToSchema` → `Schema` trong `#[derive]`), rồi import còn thiếu.
fn rewrite_uses(raw: &str, rules: &[Rule], log: &mut Log) -> String {
    let code = mask(raw);
    let statements = uses::statements(&code);
    let mut edits = Vec::new();
    let mut renames = Vec::new();
    for (index, statement) in statements.iter().enumerate() {
        // Tên mà các câu khác vẫn giữ (mục không đổi): mục đổi xong trùng tên đó thì bỏ.
        let taken: Vec<String> = statements
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .flat_map(|(_, other)| &other.items)
            .filter(|item| map(rules, &item.path).is_none())
            .filter_map(|item| item.name().map(str::to_owned))
            .collect();
        let Some(rewritten) = uses::rewrite(statement, rules, &taken) else {
            continue;
        };
        let (mut start, mut end) = (statement.start, statement.end);
        if rewritten.text.is_empty() {
            // Bỏ cả dòng, không chừa dòng trống.
            start -= statement.indent.len();
            end += usize::from(raw[end..].starts_with('\n'));
        }
        edits.push(Edit::new(start, end, &rewritten.text));
        renames.extend(rewritten.renames);
        log.change("`use` of a library or moved kernel path → kernel path");
    }
    let in_use =
        |at: usize| statements.iter().any(|statement| statement.start <= at && at < statement.end);
    for (old, new) in &renames {
        for at in find_word(&code, old) {
            if !in_use(at) && !code[..at].ends_with("::") {
                edits.push(Edit::new(at, at + old.len(), new));
            }
        }
    }
    let text = apply(raw, edits);
    add_missing(&text, &log.needs)
}

/// Thêm `use` cho đường dẫn lượt một cần (`endpoint`…) mà tên chưa có trong file: sau câu `use` cấp ngoài cùng
/// cuối cùng, hay sau phần đầu file.
fn add_missing(raw: &str, needs: &[Vec<String>]) -> String {
    let statements = uses::statements(&mask(raw));
    let names: Vec<&str> = statements
        .iter()
        .flat_map(|statement| &statement.items)
        .filter_map(uses::Item::name)
        .collect();
    let missing: String = needs
        .iter()
        .filter(|path| path.last().is_some_and(|last| !names.contains(&last.as_str())))
        .map(|path| format!("use {};\n", path.join("::")))
        .collect();
    if missing.is_empty() {
        return raw.to_owned();
    }
    let at = statements
        .iter()
        .filter(|statement| statement.indent.is_empty())
        .map(|statement| statement.end + usize::from(raw[statement.end..].starts_with('\n')))
        .max()
        .unwrap_or_else(|| after_header(raw));
    apply(raw, vec![Edit::new(at, at, &missing)])
}

/// Sau các dòng `//!` và `#![…]` đầu file.
fn after_header(raw: &str) -> usize {
    let mut at = 0;
    for line in raw.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//!") || trimmed.starts_with("#![") || trimmed.is_empty() {
            at += line.len();
        } else {
            break;
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thuoc_tinh_va_derive_cua_thu_vien() {
        let raw = "use utoipa::ToSchema;\nuse validator::Validate;\n\n#[derive(Debug, Validate, ToSchema)]\nstruct A;\n\n\
                   #[async_trait::async_trait]\nimpl T for A {}\nfn f(Path(id): axum::extract::Path<Uuid>) {}\n";
        let outcome = upgrade(raw);
        assert_eq!(
            outcome.text,
            "use autoxide_kernel::http::Schema;\nuse autoxide_kernel::http::Validate;\n\n\
             #[derive(Debug, Validate, Schema)]\nstruct A;\n\n#[autoxide_kernel::async_trait]\nimpl T for A {}\n\
             fn f(Path(id): autoxide_kernel::http::Path<Uuid>) {}\n"
        );
        assert!(outcome.log.findings.is_empty());
    }

    #[test]
    fn handler_tra_no_content() {
        let raw = "use axum::http::StatusCode;\nasync fn d() -> Result<StatusCode, Error> {\n    \
                   Ok(StatusCode::NO_CONTENT)\n}\n";
        assert_eq!(
            upgrade(raw).text,
            "use autoxide_kernel::http::NoContent;\nasync fn d() -> Result<NoContent, Error> {\n    Ok(NoContent)\n}\n"
        );
    }

    #[test]
    fn test_dung_status_code_cua_testkit() {
        let raw = "use autoxide_testkit::TestApp;\nuse axum::http::StatusCode;\nfn t(r: R) {\n    \
                   assert_eq!(r.status(), StatusCode::OK);\n    schema_snapshot(app.database().write());\n}\n";
        assert_eq!(
            upgrade(raw).text,
            "use autoxide_testkit::TestApp;\nuse autoxide_testkit::http::StatusCode;\nfn t(r: R) {\n    \
             assert_eq!(r.status_code(), StatusCode::OK);\n    schema_snapshot(app.database());\n}\n"
        );
    }

    #[test]
    fn duong_dan_thu_nghiem_va_import_them() {
        let raw = "//! Doc.\n\nuse autoxide_kernel::{error::Error, sync::SyncResource};\n\n\
                   #[utoipa::path(get, path = \"/\", extensions((\"x-public\" = json!(true))), responses())]\nfn g() {}\n\
                   fn h() -> autoxide_kernel::blocks::BlockType { todo() }\n";
        let text = upgrade(raw).text;
        assert_eq!(
            text,
            "//! Doc.\n\nuse autoxide_kernel::error::Error;\nuse autoxide_kernel::unstable::sync::SyncResource;\n\
             use autoxide_kernel::http::endpoint;\n\n#[endpoint(get, path = \"/\", public, responses())]\nfn g() {}\n\
             fn h() -> autoxide_kernel::unstable::blocks::BlockType { todo() }\n"
        );
    }
}
