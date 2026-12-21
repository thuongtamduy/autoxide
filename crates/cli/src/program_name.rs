//! Luật `program-name`: thông báo cho người vận hành không viết cứng tên lệnh `autoxide …`. Binary dựng từ Autoxide có
//! thể mang tên khác (`Autoxide::new().name("acme")`), nên lệnh trong lỗi, gợi ý `doctor`, log phải ghi
//! `{program} …` (lỗi và bản dịch: kernel tự điền) hay dựng bằng `autoxide_kernel::program::command(…)`.
//!
//! Xét `src/` của kernel, binary, host và module (bỏ dòng chú thích `//`, file test `tests.rs` / `*_tests.rs`, thư mục
//! `tests/` / `e2e/`, và khối `#[cfg(test)] mod … {` tới cuối file) cùng `locales/*.json`. Không có danh sách chỗ cũ.

use std::fs;
use std::path::Path;

use crate::boundaries::{Violation, rust_files};
use crate::workspace::{Role, Workspace};

const MESSAGE: &str = "a command written as `autoxide …` names the wrong program when the server is built with \
                       another name: write `{program} …` (errors and translations fill it in) or build it with \
                       `autoxide_kernel::program::command(\"…\")`";

/// Vi phạm `program-name` của kernel, binary, host và module.
pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for package in &workspace.packages {
        if !matches!(package.role, Role::Kernel | Role::Module | Role::App | Role::Host) {
            continue;
        }
        let root = workspace.root.join(&package.dir);
        if root.join("src").is_dir() {
            for file in rust_files(&root.join("src"))? {
                if is_test_file(&file) {
                    continue;
                }
                let text = read(&root, &package.dir, &file)?;
                violations.extend(violations_in(&format!("{}/{file}", package.dir), &text, true));
            }
        }
        let locales = root.join("locales");
        if locales.is_dir() {
            let entries = fs::read_dir(&locales)
                .map_err(|error| format!("{}/locales: {error}", package.dir))?;
            let mut names: Vec<String> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".json"))
                .collect();
            names.sort();
            for name in names {
                let file = format!("locales/{name}");
                let text = read(&root, &package.dir, &file)?;
                violations.extend(violations_in(&format!("{}/{file}", package.dir), &text, false));
            }
        }
    }
    Ok(violations)
}

fn read(root: &Path, dir: &str, file: &str) -> Result<String, String> {
    fs::read_to_string(root.join(file)).map_err(|error| format!("{dir}/{file}: {error}"))
}

fn is_test_file(file: &str) -> bool {
    file.ends_with("/tests.rs")
        || file.ends_with("_tests.rs")
        || file.contains("/tests/")
        || file.contains("/e2e/")
}

/// Một vi phạm cho mỗi dòng nhắc lệnh `autoxide …`. `rust`: bỏ chú thích `//` và khối test cuối file.
fn violations_in(path: &str, text: &str, rust: bool) -> Vec<Violation> {
    let lines: Vec<&str> = text.lines().collect();
    let mut violations = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if rust && starts_test_module(&lines, index) {
            break;
        }
        if rust && line.trim_start().starts_with("//") {
            continue;
        }
        if names_command(line) {
            violations.push(Violation {
                rule: "program-name",
                location: format!("{path}:{}", index + 1),
                message: MESSAGE.to_owned(),
            });
        }
    }
    violations
}

/// `#[cfg(test)]` ngay trên một `mod … {` viết tại chỗ (không phải `mod tests;` trỏ file riêng).
fn starts_test_module(lines: &[&str], index: usize) -> bool {
    lines[index].trim() == "#[cfg(test)]"
        && lines.get(index + 1).is_some_and(|next| {
            let next = next.trim();
            (next.starts_with("mod ") || next.starts_with("pub(crate) mod ")) && next.ends_with('{')
        })
}

/// `` `autoxide `` rồi một lệnh (chữ thường) hay chuỗi viết tiếp ở dòng sau (`\`).
fn names_command(line: &str) -> bool {
    line.match_indices("`autoxide ").any(|(at, found)| {
        let rest = &line[at + found.len()..];
        rest.chars().next().is_none_or(|c| c.is_ascii_lowercase() || c == '\\')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bat_lenh_viet_cung_bo_chu_thich_va_khoi_test() {
        let text = "// `autoxide doctor` trong chú thích\n\
                    let hint = \"Run `autoxide migrate up`.\";\n\
                    let ok = \"Run `{program} migrate up`.\";\n\
                    let image = \"ghcr.io/x/autoxide\";\n\
                    let wrapped = \"run `autoxide \\\n\
                    #[cfg(test)]\n\
                    mod tests {\n\
                    \x20   const X: &str = \"`autoxide doctor`\";\n\
                    }\n";
        let found: Vec<String> =
            violations_in("x.rs", text, true).into_iter().map(|v| v.location).collect();
        assert_eq!(found, ["x.rs:2", "x.rs:5"]);
    }

    #[test]
    fn ban_dich_cung_bi_xet() {
        let text = "{\n  \"a\": \"chạy `autoxide keys init`\",\n  \"b\": \"chạy `{program} keys init`\"\n}\n";
        let found: Vec<String> =
            violations_in("vi.json", text, false).into_iter().map(|v| v.location).collect();
        assert_eq!(found, ["vi.json:2"]);
    }

    #[test]
    fn file_test_bi_bo_qua() {
        assert!(is_test_file("src/commands/backup/tests.rs"));
        assert!(is_test_file("src/breached_tests.rs"));
        assert!(is_test_file("src/e2e/faults.rs"));
        assert!(!is_test_file("src/commands/doctor.rs"));
    }
}
