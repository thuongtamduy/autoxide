//! `#[utoipa::path(…)]` → `#[endpoint(…)]`, và router của `utoipa_axum` → `routes![…]` của kernel.
//!
//! `#[endpoint]` nhận đúng cú pháp của `utoipa::path`, cộng thêm khai báo ai được gọi. Lượt này:
//! - `extensions(("x-permissions" = json!(["a.b"])))` → `permission = "a.b"` (rỗng → `signed_in`), `x-public` →
//!   `public`, `x-approval` → `approval = "agent"`; mục `x-…` khác giữ trong `extensions`;
//! - bỏ `operation_id` trùng tên hàm và `security(("bearer" = []))` (macro tự thêm);
//! - giữ nguyên `responses` (401 / 403 viết tay vẫn được, macro chỉ thêm khi thiếu).
//!
//! Sửa tại chỗ từng mục (xoá / thay đoạn byte), không viết lại cả thuộc tính: rustfmt không định dạng bên trong
//! thuộc tính của macro, nên giữ được cách xuống dòng của tác giả.

use super::edit::{Edit, Log};

const ATTRIBUTE: &str = "#[utoipa::path(";

/// Đổi mọi `#[utoipa::path(…)]` trong `raw`; `code` là bản đã che comment / chuỗi (cùng vị trí).
pub(crate) fn rewrite(raw: &str, code: &str, log: &mut Log) -> Vec<Edit> {
    let mut edits = Vec::new();
    let mut search = 0;
    while let Some(found) = code[search..].find(ATTRIBUTE) {
        let start = search + found;
        let open = start + ATTRIBUTE.len() - 1;
        search = open + 1;
        let Some(close) = matching(code, open) else {
            continue;
        };
        let function = function_name(code, close);
        match attribute_edits(raw, code, open, close, function.as_deref()) {
            Ok(mut inner) => {
                edits.push(Edit::new(start, open + 1, "#[endpoint("));
                edits.append(&mut inner);
                log.change("`#[utoipa::path]` → `#[endpoint]`");
                log.need(&["autoxide_kernel", "http", "endpoint"]);
            }
            Err(message) => log.finding(raw, start, "http", message),
        }
    }
    edits
}

/// Ngoặc đóng khớp với ngoặc mở ở `open`.
pub(crate) fn matching(code: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (offset, byte) in code.as_bytes()[open..].iter().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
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

/// Tên hàm ngay sau thuộc tính (bỏ qua thuộc tính khác và `pub`, `async`).
fn function_name(code: &str, after: usize) -> Option<String> {
    let rest = &code[after..];
    let at = rest.find("fn ")? + 3;
    let name: String = rest[at..]
        .chars()
        .take_while(|char| char.is_ascii_alphanumeric() || *char == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Các mục cấp ngoài cùng trong `(open, close)`: (đầu, cuối) đã cắt khoảng trắng.
pub(crate) fn items(raw: &str, code: &str, open: usize, close: usize) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut depth = 0i32;
    let mut item_start = open + 1;
    let bytes = code.as_bytes();
    let push = |from: usize, to: usize, found: &mut Vec<(usize, usize)>| {
        // Cắt khoảng trắng trên bản nguyên văn: ở bản đã che, chuỗi thành dấu cách.
        let text = &raw[from..to];
        let lead = text.len() - text.trim_start().len();
        let trail = text.len() - text.trim_end().len();
        if from + lead < to - trail {
            found.push((from + lead, to - trail));
        }
    };
    for (at, byte) in bytes.iter().enumerate().take(close).skip(open + 1) {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                push(item_start, at, &mut found);
                item_start = at + 1;
            }
            _ => {}
        }
    }
    push(item_start, close, &mut found);
    found
}

fn leading_ident(text: &str) -> &str {
    let end = text
        .find(|char: char| !(char.is_ascii_alphanumeric() || char == '_'))
        .unwrap_or(text.len());
    &text[..end]
}

/// Chuỗi literal trong `text` theo thứ tự (không xử lý ký tự thoát: tên quyền không có).
fn strings(text: &str) -> Vec<String> {
    text.split('"').skip(1).step_by(2).map(str::to_owned).collect()
}

fn squeeze(text: &str) -> String {
    text.chars().filter(|char| !char.is_whitespace()).collect()
}

/// Ai được gọi, đọc từ một mục `("x-…" = json!(…))`.
enum Entry {
    Access(String),
    Keep,
}

fn read_entry(raw_entry: &str) -> Result<Entry, String> {
    let flat = squeeze(raw_entry);
    if flat.starts_with("(\"x-permissions\"=json!([") {
        let permissions = strings(&flat).into_iter().skip(1).collect::<Vec<_>>();
        return Ok(Entry::Access(match permissions.as_slice() {
            [] => "signed_in".to_owned(),
            [one] => format!("permission = \"{one}\""),
            many => format!(
                "permission = [{}]",
                many.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", ")
            ),
        }));
    }
    if flat == "(\"x-public\"=json!(true))" {
        return Ok(Entry::Access("public".to_owned()));
    }
    if flat == "(\"x-approval\"=json!(\"agent\"))" {
        return Ok(Entry::Access("approval = \"agent\"".to_owned()));
    }
    if flat.starts_with("(\"x-permissions\"") || flat.starts_with("(\"x-public\"") {
        return Err(format!(
            "`{}` is not a plain list: write `permission = \"<module>.<action>\"`, `signed_in` or `public` by hand",
            raw_entry.trim()
        ));
    }
    Ok(Entry::Keep)
}

fn attribute_edits(
    raw: &str,
    code: &str,
    open: usize,
    close: usize,
    function: Option<&str>,
) -> Result<Vec<Edit>, String> {
    let items = items(raw, code, open, close);
    let mut remove = vec![false; items.len()];
    let mut edits = Vec::new();
    let mut has_access = false;
    for (index, &(start, end)) in items.iter().enumerate() {
        let text = &raw[start..end];
        match leading_ident(text) {
            "operation_id" => {
                remove[index] = strings(text).first().map(String::as_str) == function;
            }
            "security" => remove[index] = squeeze(text) == "security((\"bearer\"=[]))",
            "permission" | "signed_in" | "public" => has_access = true,
            "extensions" => {
                let Some(group_open) = text.find('(').map(|at| start + at) else {
                    continue;
                };
                let mut access = Vec::new();
                let mut kept = Vec::new();
                for (entry_start, entry_end) in self::items(raw, code, group_open, end - 1) {
                    match read_entry(&raw[entry_start..entry_end])? {
                        Entry::Access(declaration) => access.push(declaration),
                        Entry::Keep => kept.push(raw[entry_start..entry_end].to_owned()),
                    }
                }
                if access.is_empty() {
                    continue;
                }
                has_access = true;
                let indent = indent_of(raw, start);
                let mut parts = access;
                if !kept.is_empty() {
                    parts.push(format!("extensions({})", kept.join(", ")));
                }
                edits.push(Edit::new(start, end, &parts.join(&format!(",\n{indent}"))));
            }
            _ => {}
        }
    }
    if !has_access {
        return Err(
            "this `#[utoipa::path]` declares no `x-permissions`: convert it by hand to `#[endpoint(…)]` with \
             `permission = \"<module>.<action>\"`, `signed_in` or `public`"
                .to_owned(),
        );
    }
    // Xoá mục `i` cùng dấu phẩy và khoảng trắng tới mục sau; các mục bị xoá ở cuối thì xoá từ cuối mục giữ lại
    // cuối cùng, để không chừa dòng trống.
    let last_kept = remove.iter().rposition(|removed| !removed);
    for (index, removed) in remove.iter().enumerate() {
        if !removed {
            continue;
        }
        match (items.get(index + 1), last_kept) {
            (Some(next), Some(kept)) if index < kept => {
                edits.push(Edit::new(items[index].0, next.0, ""));
            }
            (_, Some(kept)) => {
                if index == kept + 1 {
                    let tail = items.last().map_or(close, |item| item.1);
                    edits.push(Edit::new(items[kept].1, tail, ""));
                }
            }
            (_, None) => {}
        }
    }
    Ok(edits)
}

fn indent_of(raw: &str, at: usize) -> String {
    let line_start = raw[..at].rfind('\n').map_or(0, |newline| newline + 1);
    raw[line_start..at].chars().take_while(|char| char.is_whitespace()).collect()
}

/// `.routes(routes!(a, b))` của `utoipa_axum` → `.merge(routes![a, b])`; `OpenApiRouter::new()` theo sau bởi
/// toàn `.routes(routes!(…))` → một `routes![…]`.
pub(crate) fn routes(raw: &str, code: &str, log: &mut Log) -> Vec<Edit> {
    const CALL: &str = ".routes(routes!(";
    let mut edits = Vec::new();
    // Gom chuỗi `OpenApiRouter::new()` + `.routes(routes!(…))`… trước.
    let mut covered_until = 0;
    for start in crate::source::find_word(code, "OpenApiRouter") {
        let head = "OpenApiRouter::new()";
        if !code[start..].starts_with(head) {
            continue;
        }
        let mut at = start + head.len();
        let mut handlers = Vec::new();
        loop {
            let skipped = code[at..].len() - code[at..].trim_start().len();
            if !code[at + skipped..].starts_with(CALL) {
                break;
            }
            let inner_open = at + skipped + CALL.len() - 1;
            let Some(inner_close) = matching(code, inner_open) else {
                break;
            };
            let Some(outer_close) = code[inner_close + 1..].find(')').map(|p| inner_close + 1 + p)
            else {
                break;
            };
            handlers.push(raw[inner_open + 1..inner_close].trim().trim_end_matches(',').to_owned());
            at = outer_close + 1;
        }
        if handlers.is_empty() {
            continue;
        }
        edits.push(Edit::new(start, at, &format!("routes![{}]", handlers.join(", "))));
        covered_until = at;
        log.change("`OpenApiRouter::new().routes(routes!(…))…` → `routes![…]`");
    }
    let mut search = 0;
    while let Some(found) = code[search..].find(CALL) {
        let start = search + found;
        search = start + CALL.len();
        if start < covered_until && edits.iter().any(|edit| edit.covers(start)) {
            continue;
        }
        let inner_open = start + CALL.len() - 1;
        let Some(inner_close) = matching(code, inner_open) else {
            continue;
        };
        let Some(outer_close) = code[inner_close + 1..].find(')').map(|p| inner_close + 1 + p)
        else {
            continue;
        };
        let handlers = raw[inner_open + 1..inner_close].trim().trim_end_matches(',');
        edits.push(Edit::new(start, outer_close + 1, &format!(".merge(routes![{handlers}])")));
        log.change("`.routes(routes!(…))` → `.merge(routes![…])`");
    }
    edits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::mask;

    fn run(raw: &str) -> (String, Log) {
        let mut log = Log::default();
        let code = mask(raw);
        let edits = rewrite(raw, &code, &mut log);
        (super::super::edit::apply(raw, edits), log)
    }

    #[test]
    fn doi_utoipa_path_sang_endpoint() {
        let raw = r#"#[utoipa::path(
    get,
    path = "/",
    extensions(("x-permissions" = json!(["bookmarks.read"]))),
    operation_id = "list_bookmarks",
    security(("bearer" = [])),
    params(PageQuery),
    responses(
        (status = 200, description = "One page.", body = Page<X>),
    )
)]
async fn list_bookmarks() {}
"#;
        let (out, log) = run(raw);
        assert_eq!(
            out,
            r#"#[endpoint(
    get,
    path = "/",
    permission = "bookmarks.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page.", body = Page<X>),
    )
)]
async fn list_bookmarks() {}
"#
        );
        assert!(log.findings.is_empty());
    }

    #[test]
    fn nhieu_quyen_cong_khai_va_mo_rong_khac() {
        let raw = "#[utoipa::path(post, path = \"/x\", extensions((\"x-permissions\" = json!([\"a.read\", \"a.write\"])), \
                   (\"x-approval\" = json!(\"agent\")), (\"x-other\" = json!(1))), operation_id = \"other_name\", \
                   responses((status = 204, description = \"Done.\")))]\nfn x() {}\n";
        let (out, _) = run(raw);
        assert!(out.starts_with(
            "#[endpoint(post, path = \"/x\", permission = [\"a.read\", \"a.write\"],\n"
        ));
        assert!(out.contains("approval = \"agent\",\nextensions((\"x-other\" = json!(1))), operation_id = \"other_name\""));
        let (public, _) = run(
            "#[utoipa::path(get, path = \"/\", extensions((\"x-public\" = json!(true))), responses())]\nfn y() {}\n",
        );
        assert!(public.starts_with("#[endpoint(get, path = \"/\", public, responses())]"));
    }

    #[test]
    fn thieu_quyen_thi_bao_khong_doi() {
        let raw = "#[utoipa::path(get, path = \"/\", responses())]\nfn z() {}\n";
        let (out, log) = run(raw);
        assert_eq!(out, raw);
        assert_eq!(log.findings.len(), 1);
    }

    #[test]
    fn xoa_muc_cuoi_khong_chua_dong_trong() {
        let raw = "#[utoipa::path(\n    get,\n    path = \"/\",\n    extensions((\"x-permissions\" = json!([]))),\n    \
                   responses(),\n    operation_id = \"f\",\n    security((\"bearer\" = [])),\n)]\nfn f() {}\n";
        let (out, _) = run(raw);
        assert_eq!(
            out,
            "#[endpoint(\n    get,\n    path = \"/\",\n    signed_in,\n    responses(),\n)]\nfn f() {}\n"
        );
    }

    #[test]
    fn gom_router_thanh_routes() {
        let raw = "fn r(s: S) -> OpenApiRouter {\n    OpenApiRouter::new()\n        .routes(routes!(a, b))\n        \
                   .routes(routes!(c))\n        .with_state(s)\n}\nfn o(r: OpenApiRouter) -> OpenApiRouter { r.routes(routes!(d)) }\n";
        let mut log = Log::default();
        let code = mask(raw);
        let out = super::super::edit::apply(raw, routes(raw, &code, &mut log));
        assert_eq!(
            out,
            "fn r(s: S) -> OpenApiRouter {\n    routes![a, b, c]\n        .with_state(s)\n}\nfn o(r: OpenApiRouter) -> OpenApiRouter { r.merge(routes![d]) }\n"
        );
    }
}
