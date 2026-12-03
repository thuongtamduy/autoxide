//! Hai luật của ba hạng phần công khai, chạy trong `cargo xtask check` (chỉ đọc file):
//!
//! - `module-api-tier`: `api` của module hạng ổn định (`core` / `official` trong bảng của `docs/MODULES.md`) không nhắc
//!   `unstable::` — module ổn định được dùng phần thử nghiệm của kernel bên trong, nhưng hợp đồng của nó không được
//!   lộ kiểu thử nghiệm. `api` không tham chiếu `crate::…` nên kiểu thử nghiệm chỉ vào được `api` bằng đường
//!   `autoxide_kernel::unstable::…` viết ra: đọc chữ là đủ, không cần dựng.
//! - `unstable-feature`: crate dùng `autoxide_kernel::unstable::…` trong mã không phải test thì khai
//!   `features = ["unstable"]` cho `autoxide-kernel` ở `[dependencies]`. Trong workspace cargo gộp feature (binary bật
//!   `unstable`) nên quên khai vẫn biên dịch được — chỉ lộ ra khi người khác dựng riêng crate đó.

use std::fs;

/// Chỗ cũ của `module-api-tier` (cùng định dạng `security-baseline.txt`): `api` của module ổn định đã lộ kiểu thử nghiệm
/// trước khi có luật; chỉ giảm — sửa bằng kiểu của chính module, hay module chuyển hạng thử nghiệm.
pub const BASELINE: &str = "xtask/module-api-tier-baseline.txt";

use crate::boundaries::{Violation, rust_files};
use crate::workspace::{Role, Workspace};

pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    let modules_md = fs::read_to_string(workspace.root.join("docs/MODULES.md"))
        .map_err(|error| format!("cannot read docs/MODULES.md: {error}"))?;
    let stable = crate::semver::stable_modules(&modules_md)?;
    for package in &workspace.packages {
        if !matches!(package.role, Role::Module | Role::App | Role::Host) {
            continue;
        }
        let dir = workspace.root.join(&package.dir);
        let module = package.dir.strip_prefix("modules/");
        let is_stable = module.is_some_and(|name| stable.iter().any(|stable| stable == name));
        let manifest = fs::read_to_string(dir.join("Cargo.toml"))
            .map_err(|error| format!("{}/Cargo.toml: {error}", package.dir))?;
        let declared = enables_unstable(&manifest);
        let mut first_use = None;
        for file in rust_files(&dir.join("src"))? {
            // `rust_files` trả đường dẫn tương đối so với thư mục crate (`src/…`).
            let text = fs::read_to_string(dir.join(&file))
                .map_err(|error| format!("{}/{file}: {error}", package.dir))?;
            let text = without_tests(&text);
            let in_api = file == "src/api.rs" || file.starts_with("src/api/");
            let outside_bodies = outside_fn_bodies(&text);
            for (index, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or_default();
                let location = format!("{}/{file}:{}", package.dir, index + 1);
                if code.contains("autoxide_kernel::unstable") && first_use.is_none() {
                    first_use = Some(location.clone());
                }
                // Thân hàm không thuộc hợp đồng: chỉ xét chữ ký, kiểu, `pub use`.
                let signature = outside_bodies.get(index).map_or("", String::as_str);
                if is_stable && in_api && names_unstable(signature) {
                    violations.push(Violation {
                        rule: "module-api-tier",
                        location,
                        message:
                            "the `api` of a stable module exposes an experimental kernel type \
                                  (`unstable::`)"
                                .to_owned(),
                    });
                }
            }
        }
        if let (Some(location), false) = (first_use, declared) {
            violations.push(Violation {
                rule: "unstable-feature",
                location,
                message: format!(
                    "{} uses `autoxide_kernel::unstable` but its Cargo.toml does not enable the kernel's \
                     `unstable` feature",
                    package.name
                ),
            });
        }
    }
    Ok(violations)
}

/// Dòng mã nhắc từ `unstable` đứng riêng: `unstable::…`, cả bí danh (`use autoxide_kernel::unstable as k;`,
/// `use autoxide_kernel::{unstable as k}`) — rồi `k::…` ở dòng khác vẫn bị bắt ở chính dòng `use` đó.
fn names_unstable(code: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices("unstable").any(|(at, word)| {
        let before = code[..at].chars().next_back();
        let after = code[at + word.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// Từng dòng của `text`, bỏ phần nằm trong thân `fn` (thay bằng chuỗi rỗng); dòng mở thân giữ phần trước `{`.
/// Đếm ngoặc nhọn thô — đủ cho mã đã qua rustfmt; chuỗi có `{` trong thân hàm chỉ làm thân dài/ngắn hơn trong dòng đó.
fn outside_fn_bodies(text: &str) -> Vec<String> {
    let mut kept = Vec::new();
    let mut depth = 0_i32; // > 0: đang trong thân hàm
    let mut pending_fn = false; // đã thấy `fn`, chưa tới `{` hay `;`
    for line in text.lines() {
        let code = line.split("//").next().unwrap_or_default();
        if depth > 0 {
            depth += brace_delta(code);
            kept.push(String::new());
            continue;
        }
        if code.contains("fn ") {
            pending_fn = true;
        }
        if pending_fn {
            if let Some(open) = code.find('{') {
                pending_fn = false;
                depth = brace_delta(&code[open..]);
                kept.push(code[..open].to_owned());
                continue;
            }
            if code.contains(';') {
                pending_fn = false;
            }
        }
        kept.push(code.to_owned());
    }
    kept
}

fn brace_delta(code: &str) -> i32 {
    code.chars().map(|c| i32::from(c == '{') - i32::from(c == '}')).sum()
}

/// Bỏ thân các `#[cfg(test)] mod x { … }` (giữ số dòng: dòng bị bỏ thành dòng trống).
fn without_tests(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept = Vec::with_capacity(lines.len());
    let mut index = 0;
    while index < lines.len() {
        let opens_test_module = lines[index].trim() == "#[cfg(test)]"
            && lines.get(index + 1).is_some_and(|next| {
                let next = next.trim_start();
                next.contains("mod ") && next.trim_end().ends_with('{')
            });
        if !opens_test_module {
            kept.push(lines[index]);
            index += 1;
            continue;
        }
        kept.push("");
        index += 1;
        let mut depth = 0;
        while index < lines.len() {
            depth += code_brace_delta(lines[index]);
            kept.push("");
            index += 1;
            if depth <= 0 {
                break;
            }
        }
    }
    kept.join("\n")
}

/// Số `{` trừ số `}` của dòng, bỏ phần chú thích `//` và chuỗi đơn giản.
fn code_brace_delta(line: &str) -> i32 {
    let code = line.split("//").next().unwrap_or_default();
    let mut delta = 0;
    let mut in_string = false;
    let mut previous = ' ';
    for character in code.chars() {
        match character {
            '"' if previous != '\\' => in_string = !in_string,
            '{' if !in_string => delta += 1,
            '}' if !in_string => delta -= 1,
            _ => {}
        }
        previous = character;
    }
    delta
}

/// `[dependencies]` của manifest có dòng `autoxide-kernel = { … features = [… "unstable" …] }` không.
fn enables_unstable(manifest: &str) -> bool {
    let mut section = "";
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        if section == "[dependencies]"
            && line.starts_with("autoxide-kernel")
            && line.contains("\"unstable\"")
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bo_qua_than_ham() {
        let text = "pub trait T {\n    fn a(&self) -> unstable::X;\n}\npub fn b() -> u8 {\n    unstable::y();\n    1\n}\npub fn c(\n    x: unstable::Z,\n) {\n}\n";
        let lines = outside_fn_bodies(text);
        let hits: Vec<usize> =
            (0..lines.len()).filter(|i| lines[*i].contains("unstable::")).collect();
        assert_eq!(hits, [1, 8]);
    }

    #[test]
    fn bat_ca_bi_danh() {
        assert!(names_unstable("pub use autoxide_kernel::unstable::blocks::BlockRequest;"));
        assert!(names_unstable("use autoxide_kernel::unstable as k;"));
        assert!(names_unstable("use autoxide_kernel::{error::Error, unstable as k};"));
        assert!(names_unstable("pub fn f(x: unstable::X) {"));
        assert!(!names_unstable("pub struct UnstableThing;"));
        assert!(!names_unstable("pub fn is_unstable_release() -> bool;"));
    }

    #[test]
    fn doc_feature_cua_kernel() {
        let on =
            "[dependencies]\nautoxide-kernel = { workspace = true, features = [\"unstable\"] }\n";
        let dev = "[dev-dependencies]\nautoxide-kernel = { workspace = true, features = [\"unstable\"] }\n";
        assert!(enables_unstable(on));
        assert!(!enables_unstable(dev));
        assert!(!enables_unstable("[dependencies]\nautoxide-kernel.workspace = true\n"));
    }
}
