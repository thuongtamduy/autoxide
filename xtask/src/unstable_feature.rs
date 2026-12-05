//! Luật `unstable-feature`, chạy trong `cargo xtask check` (chỉ đọc file): crate dùng `autoxide_kernel::unstable::…` trong
//! mã không phải test thì khai `features = ["unstable"]` cho `autoxide-kernel` ở `[dependencies]`. Trong workspace cargo
//! gộp feature (binary bật `unstable`) nên quên khai vẫn biên dịch được — chỉ lộ ra khi người khác dựng riêng crate đó.

use std::fs;

use crate::boundaries::{Violation, rust_files};
use crate::workspace::{Role, Workspace};

pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for package in &workspace.packages {
        if !matches!(package.role, Role::Module | Role::App | Role::Host) {
            continue;
        }
        let dir = workspace.root.join(&package.dir);
        let manifest = fs::read_to_string(dir.join("Cargo.toml"))
            .map_err(|error| format!("{}/Cargo.toml: {error}", package.dir))?;
        let declared = enables_unstable(&manifest);
        let mut first_use = None;
        for file in rust_files(&dir.join("src"))? {
            // `rust_files` trả đường dẫn tương đối so với thư mục crate (`src/…`).
            let text = fs::read_to_string(dir.join(&file))
                .map_err(|error| format!("{}/{file}: {error}", package.dir))?;
            let text = without_tests(&text);
            for (index, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or_default();
                if code.contains("autoxide_kernel::unstable") {
                    first_use = Some(format!("{}/{file}:{}", package.dir, index + 1));
                    break;
                }
            }
            if first_use.is_some() {
                break;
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
    fn doc_feature_cua_kernel() {
        let on =
            "[dependencies]\nautoxide-kernel = { workspace = true, features = [\"unstable\"] }\n";
        let dev = "[dev-dependencies]\nautoxide-kernel = { workspace = true, features = [\"unstable\"] }\n";
        assert!(enables_unstable(on));
        assert!(!enables_unstable(dev));
        assert!(!enables_unstable("[dependencies]\nautoxide-kernel.workspace = true\n"));
    }
}
