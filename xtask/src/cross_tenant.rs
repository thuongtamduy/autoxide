//! Luật `cross-tenant`: mọi lý do xuyên khách mà module khai (`CrossTenant::new("<module>.<lý do>", …)`, khai trong
//! `Manifest::cross_tenant`) và mọi lý do của chính kernel (`kernel.<lý do>`, hằng trong `crates/kernel/src`) nằm trong
//! `xtask/cross-tenant-baseline.txt`, và ngược lại.
//!
//! Luật còn chặn đường quét mọi khách cũ, lý do là chuỗi tự do không khai ở đâu: gọi phương thức `.all_tenants(…)` có
//! đối số (`control_plane.all_tenants("…")`, `job.all_tenants("…")`) và `all_tenants_in`. Quét mọi khách chỉ còn một
//! đường: `sweep_all_tenants(&REASON)?` (hay `TenantDirectory`) với lý do đã khai. Các hàm cùng tên khác việc không bị
//! chặn: `.all_tenants()` không đối số (`DatabaseSweep::all_tenants`, sổ khách trả danh sách khách) và hàm tự do
//! `autoxide_testkit::all_tenants(&database)` của test (không đứng sau dấu `.`).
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
    let mut old_paths = Vec::new();
    for file in crate::lengths::rust_files(root)? {
        let module_or_kernel = file.starts_with("modules/") || file.starts_with("crates/kernel/");
        if !module_or_kernel && !file.starts_with("crates/") {
            continue;
        }
        let text = fs::read_to_string(root.join(&file))
            .map_err(|error| format!("cannot read {file}: {error}"))?;
        if text.contains("all_tenants") {
            old_paths.extend(old_path(&file, &text));
        }
        if module_or_kernel && file.contains("/src/") && !is_test_file(&file) && text.contains(TYPE)
        {
            declared.extend(keys(&file, &text));
        }
    }
    let mut violations = compare(&listed(&listed_text), &declared);
    violations.extend(kernel_names(&declared));
    violations.extend(old_paths);
    Ok(violations)
}

/// Lý do khai trong kernel mang tên `kernel.`: handle của kernel nhận mọi lý do, nên tên là chỗ duy nhất giữ trật tự.
fn kernel_names(declared: &[(String, String)]) -> Vec<Violation> {
    declared
        .iter()
        .filter(|(key, location)| {
            location.starts_with("crates/kernel/") && !key.starts_with("kernel.")
        })
        .map(|(key, location)| Violation {
            rule: RULE,
            location: location.clone(),
            message: format!(
                "the kernel's cross-tenant reason `{key}` must be named `kernel.<reason>`"
            ),
        })
        .collect()
}

/// Lời gọi đường quét mọi khách cũ (lý do là chuỗi tự do) trong mã không phải `#[cfg(test)]` của `text`: phương thức
/// `.all_tenants(<đối số>)` và mọi `all_tenants_in`.
fn old_path(file: &str, text: &str) -> Vec<Violation> {
    let source = Source::new(text);
    let tokens = tokens(&source.code);
    let mut found = Vec::new();
    for (index, (token, offset)) in tokens.iter().enumerate() {
        let at = |delta: isize| {
            index.checked_add_signed(delta).and_then(|i| tokens.get(i)).map(|(text, _)| *text)
        };
        let old = match *token {
            "all_tenants_in" => true,
            // Chuỗi đã bị che thành dấu cách trong `code`: đối số rỗng thật khi bản nguyên văn giữa hai ngoặc trống.
            "all_tenants" if at(-1) == Some(".") && at(1) == Some("(") => {
                let open = tokens.get(index + 1).map_or(0, |(_, at)| *at);
                let close = tokens.get(index + 2).map_or(open, |(_, at)| *at);
                // Comment giữa hai ngoặc cũng bị che (không có `"`); còn lại dấu `"` là đối số chuỗi.
                at(2) != Some(")") || source.raw[open + 1..close].contains('"')
            }
            _ => false,
        };
        if old {
            found.push(Violation {
                rule: RULE,
                location: format!("{file}:{}", source.line_of(*offset)),
                message: "sweeping every tenant under a free-text reason (`all_tenants(\"…\")`, `all_tenants_in`) \
                          is gone: use `sweep_all_tenants(&REASON)?` with a `CrossTenant` the module declares in \
                          `Manifest::cross_tenant`"
                    .to_owned(),
            });
        }
    }
    found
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
    fn duong_quet_cu_bi_chan_ham_cung_ten_khac_viec_thi_khong() {
        let text = "fn a(job: &JobContext) {\n    let all = job.all_tenants(\"old reason\");\n}\n\
                    fn b(plane: &ControlPlane) {\n    plane\n        .all_tenants(REASON)\n        .read();\n}\n\
                    fn c(plane: &ControlPlane, db: &Database) {\n    plane.all_tenants_in(db, \"x\");\n}\n\
                    fn d(sweep: &DatabaseSweep) {\n    sweep.all_tenants().read();\n}\n\
                    async fn e(registry: &DatabaseRegistry) {\n    registry.all_tenants().await;\n}\n\
                    fn f(database: &Database) {\n    autoxide_testkit::all_tenants(database).read();\n    \
                    all_tenants(database);\n}\n\
                    fn g(job: &JobContext) {\n    job.sweep_all_tenants(&REASON);\n}\n\
                    fn h(sweep: &DatabaseSweep) {\n    sweep.all_tenants(/* no reason */).read();\n}\n\
                    // plane.all_tenants(\"trong comment\")\n";
        let locations: Vec<String> =
            old_path("modules/x/src/a.rs", text).into_iter().map(|v| v.location).collect();
        assert_eq!(
            locations,
            ["modules/x/src/a.rs:2", "modules/x/src/a.rs:6", "modules/x/src/a.rs:10"]
        );
    }

    #[test]
    fn ly_do_cua_kernel_phai_mang_ten_kernel() {
        let text = "const A: CrossTenant = CrossTenant::new(\"kernel.sweep\", \"A.\");\n\
                    const B: CrossTenant = CrossTenant::new(\"notes.sweep\", \"B.\");\n";
        let found = keys("crates/kernel/src/a.rs", text);
        let locations: Vec<String> = kernel_names(&found).into_iter().map(|v| v.location).collect();
        assert_eq!(locations, ["crates/kernel/src/a.rs:2"]);
        // Module tự đặt tên theo module của nó (kernel kiểm lúc khởi động), luật này không xét.
        assert!(kernel_names(&keys("modules/notes/src/a.rs", text)).is_empty());
    }

    #[test]
    fn danh_sach_khop_thi_sach() {
        let found = vec![("notes.sweep".to_owned(), "f:1".to_owned())];
        assert!(compare(&listed("notes.sweep\n"), &found).is_empty());
    }
}
