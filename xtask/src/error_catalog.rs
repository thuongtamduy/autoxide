//! `docs/error-codes.md`: danh mục mọi `code` lỗi của kernel và module, sinh từ mã nguồn bằng `cargo xtask regen`
//! (`--check` báo lệch). Đây là trang mà `Problem.type` trỏ tới: `type` của mỗi lỗi là
//! `<repository>/blob/main/docs/error-codes.md#<code>` (`autoxide_kernel::response::problem_type`), nên mỗi mã có một
//! neo `<a id="<code>">` riêng.
//!
//! Đọc mã nguồn như luật `i18n` (`i18n::error_codes`): chuỗi `code` đứng ngay sau một chỗ tạo lỗi. Thêm vào đó:
//! trạng thái HTTP suy từ chỗ tạo (`Error::not_found(` → 404, `ErrorKind::Conflict,` → 409, `404 =>` → 404) và câu
//! tiếng Anh là chuỗi đứng ngay sau `code` (tham số kế). Câu tiếng Việt lấy từ `locales/vi.json` của crate. Một mã
//! dùng ở nhiều chỗ thì gom mọi trạng thái và mọi câu khác nhau.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;

use crate::i18n;
use crate::workspace::{Role, Workspace};

/// File sinh ra, tương đối so với gốc repo.
pub const FILE: &str = "docs/error-codes.md";

/// Những gì biết về một mã lỗi.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Entry {
    /// Crate định nghĩa (`crates/kernel`, `modules/content`).
    pub owner: String,
    pub statuses: BTreeSet<u16>,
    pub messages: Vec<String>,
    pub vietnamese: Option<String>,
}

/// Sinh nội dung `docs/error-codes.md` từ mã nguồn của workspace.
pub fn generate(workspace: &Workspace) -> Result<String, String> {
    let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
    for package in &workspace.packages {
        if !matches!(package.role, Role::Kernel | Role::Module | Role::Testkit) {
            continue;
        }
        let crate_dir = workspace.root.join(&package.dir);
        let translations = i18n::read_translations(workspace, package)?.unwrap_or_default();
        for file in crate::boundaries::rust_files(&crate_dir.join("src"))? {
            // Như luật `i18n`: ở testkit chỉ lệnh sinh dữ liệu đo chạy trong binary.
            if package.role == Role::Testkit && file != "src/bench_seed.rs" {
                continue;
            }
            let path = crate_dir.join(&file);
            let text = fs::read_to_string(&path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            for site in sites(&text) {
                let entry = entries
                    .entry(site.code.clone())
                    .or_insert_with(|| Entry { owner: package.dir.clone(), ..Entry::default() });
                entry.statuses.extend(site.status);
                if let Some(message) = site.message
                    && !entry.messages.contains(&message)
                {
                    entry.messages.push(message);
                }
                if entry.vietnamese.is_none() {
                    entry.vietnamese = translations.get(&site.code).cloned();
                }
            }
        }
    }
    // Mỗi trạng thái có link tới dòng "việc nên làm" của nó: thiếu dòng thì link hỏng, nên chặn ở đây.
    for (code, entry) in &entries {
        if let Some(status) = entry.statuses.iter().find(|status| action(**status).is_none()) {
            return Err(format!(
                "error code `{code}` answers HTTP {status}, which has no line in ACTIONS of xtask/src/error_catalog.rs: add one"
            ));
        }
    }
    Ok(render(&entries))
}

/// Dòng "việc nên làm" của một trạng thái.
fn action(status: u16) -> Option<&'static str> {
    ACTIONS.iter().find(|(known, _)| *known == status).map(|(_, text)| *text)
}

/// Câu cho mã không có câu cố định trong mã nguồn (câu đến từ thư viện hay tuỳ chỗ): câu đầu của việc nên làm.
fn varying_message(entry: &Entry) -> String {
    let summary = entry
        .statuses
        .iter()
        .next()
        .and_then(|status| action(*status))
        .and_then(|text| text.split(". ").next())
        .map(|sentence| sentence.trim_end_matches('.'));
    match summary {
        Some(sentence) => format!("_Varies with the cause._ {sentence}."),
        None => "_Varies with the cause._".to_owned(),
    }
}

/// Một chỗ tạo lỗi trong mã nguồn.
#[derive(Debug, PartialEq, Eq)]
pub struct Site {
    pub code: String,
    pub status: Option<u16>,
    pub message: Option<String>,
}

/// Mọi chỗ tạo lỗi trong `text` (bỏ chú thích và phần test, như `i18n::error_codes`).
pub fn sites(text: &str) -> Vec<Site> {
    let source = i18n::without_tests_and_comments(text);
    let mut found = Vec::new();
    let mut index = 0;
    while let Some(offset) = source[index..].find('"') {
        let start = index + offset;
        let Some(length) = source[start + 1..].find('"') else {
            break;
        };
        let end = start + 1 + length;
        let literal = &source[start + 1..end];
        if i18n::is_code(literal) && i18n::is_error_site(&source[..start]) {
            let (status, call) = status_of(&source[..start]);
            // Câu tiếng Anh: tham số ngay sau `code` của một lời gọi (không có ở bảng `404 =>`).
            let message = if call { message_after(&source, end + 1) } else { None };
            match const_name(&source[..start]) {
                // `…_CODE: &str = "…"`: trạng thái và câu nằm ở chỗ dùng hằng trong cùng file.
                Some(name) if status.is_none() => {
                    let uses = const_uses(&source, name);
                    if uses.is_empty() {
                        found.push(Site { code: literal.to_owned(), status, message });
                    }
                    found.extend(uses.into_iter().map(|(status, message)| Site {
                        code: literal.to_owned(),
                        status,
                        message,
                    }));
                }
                _ => found.push(Site { code: literal.to_owned(), status, message }),
            }
        }
        index = end + 1;
    }
    found
}

/// Câu tiếng Anh là tham số thứ hai của lời gọi bắt đầu ở `from` (ngay sau `code`): một chuỗi, hay tên một hằng
/// `const TÊN: &str = "…";` khai trong cùng file.
fn message_after(source: &str, from: usize) -> Option<String> {
    let arguments = i18n::split_arguments(&source[from..]);
    let argument = arguments.get(1)?.trim();
    i18n::string_literal(argument).or_else(|| const_value(source, argument))
}

/// Giá trị của `const <name>: &str = "…";` trong `source`; `None` nếu `name` không phải tên hằng như vậy.
fn const_value(source: &str, name: &str) -> Option<String> {
    if name.is_empty()
        || !name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        return None;
    }
    let declaration = format!("const {name}: &str =");
    let start = source.find(&declaration)? + declaration.len();
    let rest = &source[start..];
    let end = rest.find("\";")? + 1;
    i18n::string_literal(rest[..end].trim())
}

/// Tên hằng khi chuỗi `code` là giá trị của `const <TÊN>_CODE: &str =` (đoạn `before` kết thúc ngay trước chuỗi).
fn const_name(before: &str) -> Option<&str> {
    let rest = before.trim_end().strip_suffix('=')?.trim_end().strip_suffix("&str")?.trim_end();
    let rest = rest.strip_suffix(':')?.trim_end();
    let name_start =
        rest.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
    let name = &rest[name_start..];
    name.ends_with("_CODE").then_some(name)
}

/// Mỗi chỗ dùng hằng `name` làm `code` trong cùng file: trạng thái và câu như một chỗ tạo lỗi thường; lỗi của một
/// trường (`FieldError::new(field, NAME, "…")`) nằm trong câu trả lời 422.
fn const_uses(source: &str, name: &str) -> Vec<(Option<u16>, Option<String>)> {
    let mut uses = Vec::new();
    let mut index = 0;
    while let Some(offset) = source[index..].find(name) {
        let start = index + offset;
        let end = start + name.len();
        index = end;
        let boundary = |c: Option<char>| !c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if !boundary(source[..start].chars().next_back()) || !boundary(source[end..].chars().next())
        {
            continue;
        }
        let before = &source[..start];
        if let Some(open) = before.rfind("FieldError::new(") {
            let call_start = open + "FieldError::new(".len();
            let arguments = i18n::split_arguments(&source[call_start..]);
            // Hằng là tham số thứ hai của ĐÚNG lời gọi này (không phải một lời gọi `FieldError::new` ở xa hơn).
            if arguments.len() > 2
                && arguments[1].trim() == name
                && call_start + arguments[0].len() + 1 + arguments[1].len() >= start
            {
                let message = i18n::string_literal(arguments[2].trim());
                uses.push((Some(422), message));
                continue;
            }
        }
        if i18n::is_error_site(before) {
            let (status, call) = status_of(before);
            if call {
                uses.push((status, message_after(source, end)));
            }
        }
    }
    uses
}

/// Trạng thái HTTP của chỗ tạo lỗi kết thúc `before`, và chỗ đó có phải một lời gọi (có câu theo sau) không.
fn status_of(before: &str) -> (Option<u16>, bool) {
    let tail: String =
        before.chars().rev().take(120).collect::<Vec<_>>().into_iter().rev().collect();
    let compact = tail.split_whitespace().collect::<Vec<_>>().join(" ");
    let compact = compact.trim_end();
    for (name, status) in CONSTRUCTORS {
        if compact.ends_with(&format!("Error::{name}(")) {
            return (Some(*status), true);
        }
    }
    if let Some(rest) = compact.strip_suffix(',')
        && let Some(position) = rest.rfind("ErrorKind::")
    {
        let kind = &rest[position + "ErrorKind::".len()..];
        let status = KINDS.iter().find(|(name, _)| *name == kind).map(|(_, status)| *status);
        return (status, true);
    }
    if let Some(rest) = compact.strip_suffix("=>") {
        let digits: String =
            rest.trim_end().chars().rev().take_while(char::is_ascii_digit).collect();
        let digits: String = digits.chars().rev().collect();
        return (digits.parse().ok(), false);
    }
    // `…_CODE: &str =`: hằng dùng ở nơi khác, không biết trạng thái.
    (None, false)
}

/// Hàm tạo lỗi của `Error` (cùng danh sách với luật `i18n`) và trạng thái của chúng.
const CONSTRUCTORS: &[(&str, u16)] = &[
    ("bad_request", 400),
    ("unauthenticated", 401),
    ("forbidden", 403),
    ("not_found", 404),
    ("conflict", 409),
    ("too_many_requests", 429),
    ("unavailable", 503),
];

/// `ErrorKind` và trạng thái (như `ErrorKind::status` của kernel).
const KINDS: &[(&str, u16)] = &[
    ("BadRequest", 400),
    ("Unauthenticated", 401),
    ("Forbidden", 403),
    ("NotFound", 404),
    ("Conflict", 409),
    ("Gone", 410),
    ("PreconditionFailed", 412),
    ("PayloadTooLarge", 413),
    ("UnsupportedMediaType", 415),
    ("RangeNotSatisfiable", 416),
    ("Validation", 422),
    ("PreconditionRequired", 428),
    ("TooManyRequests", 429),
    ("UnavailableForLegalReasons", 451),
    ("Internal", 500),
    ("Unavailable", 503),
];

/// Việc nên làm theo trạng thái — phần "gợi ý sửa" chung; câu riêng của từng mã nói chi tiết.
const ACTIONS: &[(u16, &str)] = &[
    (
        400,
        "The request cannot be read: fix the JSON, a header or a parameter type. Do not retry unchanged.",
    ),
    (401, "Sign in again or refresh the access token (`WWW-Authenticate` says how), then retry."),
    (
        403,
        "The caller lacks a permission or the action is refused for this credential. The operation's `x-permissions` (OpenAPI) or the tool description names the permission; ask an administrator. Do not retry unchanged.",
    ),
    (
        404,
        "The id or path is wrong, or the record is not visible to this caller. List the collection again to find the right id.",
    ),
    (
        405,
        "This path does not take this HTTP method. The `Allow` header lists the methods it takes.",
    ),
    (
        406,
        "The server cannot answer in a type the `Accept` header allows. Accept `application/json` (or the type the operation documents).",
    ),
    (408, "The request took too long to arrive. Retry; send the body without long pauses."),
    (
        409,
        "The request conflicts with the current state. Read the record again, decide from what you read, then send a new request.",
    ),
    (410, "Gone for good (for example an expired sync cursor). Start over from the beginning."),
    (
        412,
        "The record changed since you read it. Read it again (the `ETag`), reapply your change, send the new `If-Match`.",
    ),
    (411, "The request has a body but no `Content-Length`. Send the length of the body."),
    (413, "The body is too large. Send less data (split it, or upload files directly)."),
    (
        414,
        "The URL is too long. Send fewer or shorter query parameters, or use an operation that takes a body.",
    ),
    (415, "Send `content-type: application/json` (or the type the operation documents)."),
    (416, "The `Range` lies outside the content. Ask for a range within the size."),
    (
        422,
        "A value is wrong. Fix every field listed in `errors` (all problems are listed at once), then send again.",
    ),
    (428, "This change needs `If-Match`: read the record, send its `ETag` in `If-Match`."),
    (
        429,
        "Too many calls, or a quota is used up. Wait the seconds in `Retry-After` before retrying; a quota resets at the time the message gives.",
    ),
    (
        431,
        "The request headers are too large. Send fewer or smaller headers (for example fewer cookies).",
    ),
    (451, "Hidden for legal reasons while a case is reviewed. Nothing to fix on the client side."),
    (500, "A server error. Retry later; if it persists, report the `X-Request-Id`."),
    (501, "The server does not implement this. Check the operation against the OpenAPI document."),
    (503, "Temporarily unavailable. Retry after `Retry-After` (or with backoff)."),
    (504, "A server behind this one did not answer in time. Retry later, with backoff."),
];

/// Neo của trang cho một trạng thái.
fn status_anchor(status: u16) -> String {
    format!("status-{status}")
}

fn render(entries: &BTreeMap<String, Entry>) -> String {
    let mut out = String::new();
    out.push_str(
        "<!-- Generated by `cargo xtask regen` from the source code (xtask/src/error_catalog.rs). Do not edit. -->\n\
         # Error codes\n\n\
         Every error response is RFC 9457 Problem Details. Its `type` is a link to this page, to the row of its \
         `code`: `https://github.com/<repository>/blob/main/docs/error-codes.md#<code>`. Programs branch on `code` \
         (or `type`, which is built from it); never on the text. How to read an error: \
         [`guides/errors.md`](guides/errors.md).\n\n\
         Tiếng Việt: mỗi mã có câu tiếng Việt ở cột cuối (server trả câu này khi request gửi `Accept-Language: vi`). \
         Cách đọc lỗi: [`guides/errors.vi.md`](guides/errors.vi.md).\n\n\
         A code that is not listed comes from a module outside this repository: see that module's documentation (its `type` links to that module's own page when the module declares one with `Manifest::error_docs`). \
         The message of a row is the English text the server sends; `{name}` is filled from the request. \
         _Varies with the cause_ marks a code whose text depends on where the error happened (often a library's \
         own text); the sentence after it says what the status means.\n\n\
         ## What to do, by HTTP status\n\n",
    );
    for (status, action) in ACTIONS {
        let _ = writeln!(out, "- <a id=\"{}\"></a>**{status}** — {action}", status_anchor(*status));
    }
    let mut by_owner: BTreeMap<&str, Vec<(&String, &Entry)>> = BTreeMap::new();
    for (code, entry) in entries {
        by_owner.entry(entry.owner.as_str()).or_default().push((code, entry));
    }
    // Kernel trước, rồi các module theo tên.
    let mut owners: Vec<&str> = by_owner.keys().copied().collect();
    owners.sort_by_key(|owner| (!owner.starts_with("crates/"), *owner));
    for owner in owners {
        let title = owner
            .strip_prefix("modules/")
            .map_or_else(|| format!("Kernel (`{owner}`)"), |module| format!("Module `{module}`"));
        let _ = write!(
            out,
            "\n## {title}\n\n| Code | HTTP | Message | Tiếng Việt |\n| --- | --- | --- | --- |\n"
        );
        for (code, entry) in &by_owner[owner] {
            let statuses = if entry.statuses.is_empty() {
                "—".to_owned()
            } else {
                entry
                    .statuses
                    .iter()
                    .map(|status| format!("[{status}](#{})", status_anchor(*status)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let message = if entry.messages.is_empty() {
                varying_message(entry)
            } else {
                entry.messages.iter().map(|text| cell(text)).collect::<Vec<_>>().join("<br>")
            };
            let vietnamese = entry.vietnamese.as_deref().map_or_else(|| "—".to_owned(), cell);
            let _ = writeln!(
                out,
                "| <a id=\"{code}\"></a>`{code}` | {statuses} | {message} | {vietnamese} |"
            );
        }
    }
    out
}

/// Chữ an toàn trong một ô bảng Markdown.
fn cell(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").replace('|', "\\|")
}

/// So (hay ghi) `docs/error-codes.md`. Trả `true` nếu file lệch.
pub fn apply(workspace: &Workspace, check: bool) -> Result<bool, String> {
    let content = generate(workspace)?;
    let path = workspace.root.join(FILE);
    let current = fs::read_to_string(&path).unwrap_or_default();
    if current == content {
        return Ok(false);
    }
    if !check {
        fs::write(&path, content).map_err(|error| format!("{FILE}: {error}"))?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_trang_thai_va_cau_tu_cho_tao_loi() {
        let text = r#"
fn a() -> Error { Error::not_found("notes.missing", "No note has the id `{id}`.") }
fn b() -> Error {
    Error::new(
        ErrorKind::Validation,
        "notes.bad",
        "The title is \
         too long.",
    )
}
fn c(status: u16) -> &'static str { match status { 404 => "not_found", _ => "x" } }
const LIMIT_CODE: &str = "notes.limit";
fn d() -> Error { Error::conflict("notes.taken", message()) }
#[cfg(test)]
mod tests { fn t() -> Error { Error::forbidden("notes.test_only", "x") } }
"#;
        assert_eq!(
            sites(text),
            vec![
                Site {
                    code: "notes.missing".into(),
                    status: Some(404),
                    message: Some("No note has the id `{id}`.".into())
                },
                Site {
                    code: "notes.bad".into(),
                    status: Some(422),
                    message: Some("The title is too long.".into())
                },
                Site { code: "not_found".into(), status: Some(404), message: None },
                Site { code: "notes.limit".into(), status: None, message: None },
                Site { code: "notes.taken".into(), status: Some(409), message: None },
            ]
        );
    }

    #[test]
    fn moi_ma_co_mot_neo_va_o_bang_an_toan() {
        let mut entries = BTreeMap::new();
        entries.insert(
            "notes.missing".to_owned(),
            Entry {
                owner: "modules/notes".into(),
                statuses: BTreeSet::from([404]),
                messages: vec!["a | b".into()],
                vietnamese: Some("Không có.".into()),
            },
        );
        let page = render(&entries);
        assert!(page.contains(
            "| <a id=\"notes.missing\"></a>`notes.missing` | [404](#status-404) | a \\| b | Không có. |"
        ));
        assert!(page.contains("<a id=\"status-404\"></a>"));
    }

    #[test]
    fn ma_khai_bang_hang_lay_trang_thai_va_cau_tu_cho_dung() {
        let text = r#"
const STALE: &str = "The record changed.";
const LINK_CODE: &str = "kernel.link_bad";
fn a() -> Error { Error::new(ErrorKind::PreconditionFailed, "kernel.stale", STALE) }
fn b() -> FieldError { FieldError::new("value", LINK_CODE, "must start with `https://`") }
"#;
        assert_eq!(
            sites(text),
            vec![
                Site {
                    code: "kernel.link_bad".into(),
                    status: Some(422),
                    message: Some("must start with `https://`".into())
                },
                Site {
                    code: "kernel.stale".into(),
                    status: Some(412),
                    message: Some("The record changed.".into())
                },
            ]
        );
    }

    #[test]
    fn ma_khong_co_cau_co_dinh_noi_ro() {
        let entry = Entry { statuses: BTreeSet::from([409]), ..Entry::default() };
        assert_eq!(
            varying_message(&entry),
            "_Varies with the cause._ The request conflicts with the current state."
        );
        assert_eq!(varying_message(&Entry::default()), "_Varies with the cause._");
    }

    /// Mọi trạng thái của `ErrorKind` có dòng "việc nên làm".
    #[test]
    fn moi_trang_thai_co_viec_nen_lam() {
        for (_, status) in KINDS.iter().chain(CONSTRUCTORS) {
            assert!(ACTIONS.iter().any(|(known, _)| known == status), "{status}");
        }
    }
}
