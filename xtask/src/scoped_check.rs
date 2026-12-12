//! Luật `scoped-check` về permission theo nút (`ScopedPermission`):
//!
//! - Một permission theo nút mà crate chỉ kiểm "có ở đâu đó" (`principal.require(&X)`,
//!   `principal.may_attempt(&X)`, `principal.has(&X)`) và không ở đâu trong crate kiểm theo nút của dữ liệu
//!   (`require_at`, `require_write_at`, `check`, `scope`, các dạng `*_on`, `default_unit`) — kể cả qua một hàm của
//!   crate mà thân có những lời gọi đó. Đây là lỗi đã gặp nhiều lần (content, bookings, promotions, ops): người có
//!   quyền ở nhánh A sửa được bản ghi của nhánh B. Cố ý (vd permission chỉ mở một trang tổng hợp không gắn nút) thì
//!   ghi `// scoped-check: <lý do>` ngay trên dòng.
//! - Hằng permission theo nút phải mang kiểu `ScopedPermission`: khai `const X: Permission =
//!   ScopedPermission::new(..).permission()` ngoài test là lách kiểu (có lại `require` / `has`), luôn báo. Đường cũ
//!   (`Permission::scoped`, `OrgTarget::new`, `Principal::grants` / `home_org` công khai) đã gỡ khỏi kernel: dùng lại
//!   thì không biên dịch.
//!
//! Luật dạng văn bản trên code đã che comment / chuỗi / test (`source.rs`): lưới chặn lỗi vô ý, không phải trình
//! biên dịch. Giới hạn: độ phủ tính theo CẢ crate — một lời kiểm theo nút ở bất kỳ đâu trong crate làm mọi
//! `may_attempt(&X)` khác của crate qua, nên luật bắt crate hoàn toàn không kiểm theo nút, không bắt một đường phụ
//! (tool, thao tác hàng loạt) quên kiểm — phần đó do test rò nhánh (`branch_leak_check`) và người rà. Permission
//! truyền qua biến (không phải tên hằng) không được nhận ra. Với hằng `ScopedPermission`, `require` / `has` / `allows`
//! (qua `.permission()`, `.into()`, `.name()`) luôn bị báo.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::boundaries::Violation;
use crate::source::{Source, find_word, is_ident_byte, is_test_file};

pub const RULE: &str = "scoped-check";
/// Chú thích miễn trừ cho một chỗ kiểm "có ở đâu đó" cố ý.
pub const MARKER: &str = "scoped-check:";

/// Lời gọi kiểm theo nút của dữ liệu.
const NODE_CHECKS: &[&str] = &[
    "require_at",
    "require_write_at",
    "require_write_at_unlocked",
    "check",
    "check_on",
    "require_on",
    "require_write_on",
    "scope",
    "scope_on",
    "scope_condition_on",
    "default_unit",
];
/// Lời gọi chỉ hỏi "có ở đâu đó".
const ATTEMPTS: &[&str] =
    &["require", "may_attempt", "has", "allows", "require_any", "require_any_named"];
/// Trong số đó, những lời gọi `ScopedPermission` không có: gặp chúng với một `ScopedPermission` nghĩa là đã lách kiểu
/// (`X.permission()`, `X.into()`, `X.name()`), luôn báo.
const NOT_FOR_SCOPED: &[&str] = &["require", "has", "allows", "require_any", "require_any_named"];
/// Nơi kernel định nghĩa chính các hàm này (không tính là chỗ lách kiểu).
const DEFINITIONS: &str = "crates/kernel/src/security/access/";

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let mut crates: BTreeMap<String, Vec<(String, Source)>> = BTreeMap::new();
    for file in crate::lengths::rust_files(root)? {
        let Some(name) = crate_of(&file) else { continue };
        if is_test_file(&file) {
            continue;
        }
        let text = fs::read_to_string(root.join(&file))
            .map_err(|error| format!("cannot read {file}: {error}"))?;
        crates.entry(name).or_default().push((file, Source::new(&text)));
    }
    Ok(crates.values().flat_map(|files| check_crate(files)).collect())
}

/// Crate của `file`: `modules/<tên>` hay `crates/kernel`, chỉ phần `src/`.
fn crate_of(file: &str) -> Option<String> {
    let mut parts = file.splitn(4, '/');
    let (top, name, src) = (parts.next()?, parts.next()?, parts.next()?);
    let wanted = top == "modules" || (top == "crates" && name == "kernel");
    (wanted && src == "src").then(|| format!("{top}/{name}"))
}

/// Phần không đọc đĩa của [`check`] cho một crate, để test được.
fn check_crate(files: &[(String, Source)]) -> Vec<Violation> {
    let mut violations = Vec::new();
    let mut scoped = BTreeSet::new();
    // Hằng khai kiểu `ScopedPermission`: không được qua `require` / `has` bằng cách lách kiểu.
    let mut typed = BTreeSet::new();
    let declared: Vec<(&String, &Source, String, Declared, usize)> = files
        .iter()
        .flat_map(|(file, source)| {
            scoped_declarations(&source.code)
                .into_iter()
                .map(move |(name, how, at)| (file, source, name, how, at))
        })
        .collect();
    // Hằng theo nút khai trực tiếp; bí danh (`X.permission()`) chỉ theo nút khi trỏ tới một hằng trong số này.
    let direct: BTreeSet<&str> = declared
        .iter()
        .filter(|(.., how, _)| !matches!(how, Declared::Alias(_)))
        .map(|(_, _, name, ..)| name.as_str())
        .collect();
    for (file, source, name, how, at) in &declared {
        let untyped = match how {
            Declared::Typed => false,
            Declared::Untyped => true,
            Declared::Alias(base) if direct.contains(base.as_str()) => true,
            Declared::Alias(_) => continue,
        };
        if !untyped {
            typed.insert(name.clone());
        } else if !file.starts_with(DEFINITIONS) {
            violations.push(Violation {
                rule: RULE,
                location: format!("{file}:{}", source.line_of(*at)),
                message: format!(
                    "`{name}` is a unit-level permission typed `Permission`: declare it \
                     `const {name}: ScopedPermission = ScopedPermission::new(..)`, which has no `require` / `has`, \
                     and list it with `.permission()`"
                ),
            });
        }
        scoped.insert(name.clone());
    }
    let (helpers, mut covered) = node_helpers(files);
    for (_, source) in files {
        for callee in NODE_CHECKS.iter().copied().chain(helpers.iter().map(String::as_str)) {
            for arguments in calls(&source.code, callee) {
                covered.extend(identifiers(arguments));
            }
        }
    }
    for (file, source) in files {
        for attempt in ATTEMPTS {
            for (at, arguments) in method_calls(&source.code, attempt) {
                // Mọi tên trong đối số, không chỉ tên cuối: `require(&X.permission())` có tên cuối là `permission`.
                let names = identifiers(arguments);
                let bypass = NOT_FOR_SCOPED
                    .contains(attempt)
                    .then(|| names.iter().find(|name| typed.contains(*name)))
                    .flatten();
                let uncovered =
                    names.iter().find(|name| scoped.contains(*name) && !covered.contains(*name));
                let Some(name) = bypass.or(uncovered).cloned() else { continue };
                let line = source.line_of(at);
                if source.has_marker(line, MARKER) {
                    continue;
                }
                if bypass.is_some() {
                    violations.push(Violation {
                        rule: RULE,
                        location: format!("{file}:{line}"),
                        message: format!(
                            "`{name}` is a `ScopedPermission`, which has no `{attempt}` on purpose: holding it at \
                             some unit says nothing about the record. Refuse early with `may_attempt`, and check \
                             the record's unit with `require_at` / `require_write_at` / `check` / `scope`"
                        ),
                    });
                    continue;
                }
                violations.push(Violation {
                    rule: RULE,
                    location: format!("{file}:{line}"),
                    message: format!(
                        "`{name}` is a permission on data at a unit, but this crate only checks that the caller \
                         holds it somewhere (`{attempt}`): check the record's unit with `require_at` / \
                         `require_write_at` / `check`, filter lists with `scope`, pick a new record's unit with \
                         `default_unit`; if this check is enough on purpose, write `// {MARKER} <why>` above it"
                    ),
                });
            }
        }
    }
    violations
}

/// Cách một hằng permission theo nút được khai.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Declared {
    /// `ScopedPermission`.
    Typed,
    /// Kiểu `Permission` dựng từ `ScopedPermission::new(..)`.
    Untyped,
    /// Kiểu `Permission` lấy từ một hằng khác (`X.permission()`, `X.into()`): theo nút nếu hằng đó theo nút.
    Alias(String),
}

/// Hằng permission (có thể) theo nút khai trong `code`: (tên, cách khai, vị trí).
fn scoped_declarations(code: &str) -> Vec<(String, Declared, usize)> {
    let mut found = Vec::new();
    let starts = find_word(code, "const").into_iter().map(|at| (at, "const"));
    for (at, keyword) in
        starts.chain(find_word(code, "static").into_iter().map(|at| (at, "static")))
    {
        let rest = &code[at + keyword.len()..];
        let Some(colon) = rest.find(':') else { continue };
        let name = rest[..colon].trim();
        if name.is_empty() || !name.bytes().all(is_ident_byte) {
            continue;
        }
        let Some(end) = rest.find(';') else { continue };
        let declaration = &rest[colon + 1..end];
        let Some((kind, value)) = declaration.split_once('=') else { continue };
        let compact: String = value.chars().filter(|c| !c.is_whitespace()).collect();
        match kind.trim() {
            "ScopedPermission" => found.push((name.to_owned(), Declared::Typed, at)),
            "Permission" if compact.contains("ScopedPermission::new(") => {
                found.push((name.to_owned(), Declared::Untyped, at))
            }
            // `const X: Permission = SCOPED.permission();` (hay `.into()`): lách kiểu nếu `SCOPED` theo nút.
            "Permission" => {
                let base = compact
                    .strip_suffix(".permission()")
                    .or_else(|| compact.strip_suffix(".into()"))
                    .map(|base| base.rsplit("::").next().unwrap_or(base).trim_start_matches('&'));
                if let Some(base) =
                    base.filter(|base| !base.is_empty() && base.bytes().all(is_ident_byte))
                {
                    found.push((name.to_owned(), Declared::Alias(base.to_owned()), at));
                }
            }
            _ => {}
        }
    }
    found
}

/// Các hàm của crate kiểm theo nút, bắc cầu: thân gọi một lời kiểm theo nút hay một hàm như vậy — truyền permission
/// vào chúng cũng là kiểm theo nút. Kèm các tên nhắc trong thân của chúng ngoài lời gọi "có ở đâu đó" (permission chọn
/// bên trong hàm, vd theo một enum `Need`, rồi truyền xuống bằng biến).
fn node_helpers(files: &[(String, Source)]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut functions: Vec<(String, &str)> = Vec::new();
    for (_, source) in files {
        let code = &source.code;
        for at in find_word(code, "fn") {
            let rest = &code[at + 2..];
            let name: String = rest
                .trim_start()
                .bytes()
                .take_while(|byte| is_ident_byte(*byte))
                .map(char::from)
                .collect();
            if name.is_empty() || NODE_CHECKS.contains(&name.as_str()) {
                continue;
            }
            if let Some(body) = body_of(code, at) {
                functions.push((name, body));
            }
        }
    }
    let mut helpers: BTreeSet<String> = BTreeSet::new();
    loop {
        let before = helpers.len();
        for (name, body) in &functions {
            if helpers.contains(name) {
                continue;
            }
            let found = NODE_CHECKS
                .iter()
                .copied()
                .chain(helpers.iter().map(String::as_str))
                .any(|callee| !calls(body, callee).is_empty());
            if found {
                helpers.insert(name.clone());
            }
        }
        if helpers.len() == before {
            break;
        }
    }
    let mut named = BTreeSet::new();
    for (name, body) in &functions {
        if !helpers.contains(name) {
            continue;
        }
        let mut text = (*body).to_owned();
        for attempt in ATTEMPTS {
            for (_, arguments) in method_calls(body, attempt) {
                text = text.replace(arguments, " ");
            }
        }
        named.extend(identifiers(&text));
    }
    (helpers, named)
}

/// Thân `{…}` của hàm bắt đầu ở `function`; `None` cho khai báo không thân (trait).
fn body_of(code: &str, function: usize) -> Option<&str> {
    let open = function + code[function..].find('(')?;
    let close = matching(code, open, b'(', b')')?;
    let bytes = code.as_bytes();
    let mut index = close;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => {
                let end = matching(code, index, b'{', b'}')?;
                return Some(&code[index..=end]);
            }
            b';' => return None,
            _ => index += 1,
        }
    }
    None
}

fn matching(code: &str, open: usize, left: u8, right: u8) -> Option<usize> {
    let mut depth = 0i32;
    for (offset, byte) in code.as_bytes().get(open..)?.iter().enumerate() {
        if *byte == left {
            depth += 1;
        } else if *byte == right {
            depth -= 1;
            if depth == 0 {
                return Some(open + offset);
            }
        }
    }
    None
}

/// Đối số của mọi lời gọi `callee(…)` (hàm hay method) trong `code`.
fn calls<'a>(code: &'a str, callee: &str) -> Vec<&'a str> {
    let mut found = Vec::new();
    for at in find_word(code, callee) {
        let after = at + callee.len();
        let rest = &code[after..];
        let open = after + (rest.len() - rest.trim_start().len());
        if code.as_bytes().get(open) != Some(&b'(') {
            continue;
        }
        if let Some(close) = matching(code, open, b'(', b')') {
            found.push(&code[open + 1..close]);
        }
    }
    found
}

/// Như [`calls`], chỉ dạng method `.callee(…)`, kèm vị trí.
fn method_calls<'a>(code: &'a str, callee: &str) -> Vec<(usize, &'a str)> {
    let mut found = Vec::new();
    for at in find_word(code, callee) {
        if code[..at].trim_end().as_bytes().last() != Some(&b'.') {
            continue;
        }
        let after = at + callee.len();
        if code.as_bytes().get(after) != Some(&b'(') {
            continue;
        }
        if let Some(close) = matching(code, after, b'(', b')') {
            found.push((at, &code[after + 1..close]));
        }
    }
    found
}

fn identifiers(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty() && !word.as_bytes()[0].is_ascii_digit())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(files: &[(&str, &str)]) -> Vec<(&'static str, String)> {
        let files: Vec<(String, Source)> =
            files.iter().map(|(file, text)| ((*file).to_owned(), Source::new(text))).collect();
        check_crate(&files)
            .into_iter()
            .map(|violation| (violation.rule, violation.location))
            .collect()
    }

    const PERMISSIONS: &str = "pub const READ: ScopedPermission = ScopedPermission::new(\"n.read\", \"R.\");\n\
                               pub const OLD: Permission = ScopedPermission::new(\"n.old\", \"O.\")\n    .permission();\n\
                               pub const PLAIN: Permission = Permission::new(\"n.plain\", \"P.\");\n\
                               pub const ALIAS: Permission = READ.permission();\n\
                               pub const OTHER: Permission = PLAIN.into();\n";

    #[test]
    fn chi_kiem_co_o_dau_do_bi_bao() {
        let service = "fn get(p: &Principal) -> R {\n    p.may_attempt(&READ)?;\n    p.require(&perms::OLD)?;\n    \
                       p.require(&PLAIN)?;\n    Ok(())\n}\n";
        let found =
            run(&[("modules/n/src/perms.rs", PERMISSIONS), ("modules/n/src/service.rs", service)]);
        // Hằng theo nút mang kiểu `Permission` (lách kiểu): báo ở chỗ khai.
        assert!(found.contains(&(RULE, "modules/n/src/perms.rs:2".to_owned())), "{found:?}");
        // Bí danh của hằng theo nút cũng là lách kiểu; bí danh của hằng thường thì không.
        assert!(found.contains(&(RULE, "modules/n/src/perms.rs:5".to_owned())), "{found:?}");
        assert!(!found.contains(&(RULE, "modules/n/src/perms.rs:6".to_owned())), "{found:?}");
        assert!(found.contains(&(RULE, "modules/n/src/service.rs:2".to_owned())), "{found:?}");
        assert!(found.contains(&(RULE, "modules/n/src/service.rs:3".to_owned())), "{found:?}");
        assert_eq!(
            found.iter().filter(|(rule, _)| *rule == RULE).count(),
            4,
            "PLAIN is not scoped: {found:?}"
        );
    }

    // Lách kiểu `ScopedPermission` để gọi `require` / `has` / `allows`: luôn bị báo, kể cả khi crate có kiểm theo nút.
    #[test]
    fn lach_kieu_scoped_permission_bi_bao() {
        let service = "fn get(p: &Principal) -> R {\n    p.require(&READ.permission())?;\n    \
                       p.has(&READ.into());\n    p.allows(READ.name());\n    p.require_at(db, &READ, t)\n}\n";
        let found =
            run(&[("modules/n/src/perms.rs", PERMISSIONS), ("modules/n/src/service.rs", service)]);
        let lines: Vec<&str> = found
            .iter()
            .filter(|(rule, location)| *rule == RULE && location.contains("service.rs"))
            .map(|(_, location)| location.as_str())
            .collect();
        assert_eq!(
            lines,
            [
                "modules/n/src/service.rs:2",
                "modules/n/src/service.rs:3",
                "modules/n/src/service.rs:4"
            ]
        );
    }

    #[test]
    fn kiem_theo_nut_truc_tiep_hay_qua_ham_cua_crate_thi_qua() {
        let service = "fn get(p: &Principal) -> R {\n    p.may_attempt(&READ)?;\n    p.require(&OLD)?;\n    \
                       guard(p, &OLD)?;\n    Ok(())\n}\n\
                       fn list(p: &Principal) -> R { let c = p.scope(&READ, Col::A, None)?; Ok(()) }\n\
                       async fn guard(p: &Principal, x: &Permission) -> R {\n    \
                       p.require_write_at(db, x, OrgTarget::owned(o, None)).await\n}\n\
                       fn note(p: &Principal) -> R {\n    // scoped-check: the summary page has no unit\n    \
                       p.require(&OLD)\n}\n";
        let found =
            run(&[("modules/n/src/perms.rs", PERMISSIONS), ("modules/n/src/service.rs", service)]);
        assert!(
            found.iter().all(|(rule, location)| *rule != RULE || location.contains("perms.rs")),
            "{found:?}"
        );
        // Hai tầng hàm phụ, hay permission chọn trong thân hàm kiểm theo nút (theo enum) rồi truyền bằng biến.
        let deep = "fn get(p: &Principal) -> R {\n    p.require(&OLD)?;\n    p.may_attempt(&READ)?;\n    \
                    outer(p, &OLD)?;\n    by_need(p, Need::Read)\n}\n\
                    fn outer(p: &Principal, x: &Permission) -> R { inner(p, x) }\n\
                    fn inner(p: &Principal, x: &Permission) -> R { p.check(db, x, t) }\n\
                    fn by_need(p: &Principal, need: Need) -> R {\n    \
                    let x = match need { Need::Read => &READ };\n    p.require_at(db, x, t)\n}\n";
        let found =
            run(&[("modules/n/src/perms.rs", PERMISSIONS), ("modules/n/src/service.rs", deep)]);
        assert!(
            found.iter().all(|(rule, location)| *rule != RULE || location.contains("perms.rs")),
            "{found:?}"
        );
    }

    #[test]
    fn crate_cua_file() {
        assert_eq!(crate_of("modules/notes/src/http.rs").as_deref(), Some("modules/notes"));
        assert_eq!(crate_of("crates/kernel/src/ops/x.rs").as_deref(), Some("crates/kernel"));
        assert_eq!(crate_of("crates/app/src/main.rs"), None);
        assert_eq!(crate_of("modules/notes/tests/x.rs"), None);
    }
}
