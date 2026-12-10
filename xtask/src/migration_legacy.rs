//! Luật `migration-legacy`: chặn đường viết migration cũ (`MigrationTrait` + `MigrationName` + `SchemaManager` của
//! `sea-orm-migration`, chữ ký lộ kiểu sea-query / SeaORM) quay lại. Kernel đã gỡ các tên đó; migration viết bằng
//! `Migration` + `Plan`. Mỗi dòng code nhắc một tên cũ là một vi phạm (không có danh sách chỗ cũ: chỗ nào cũng chặn).
//!
//! Xét mọi file `.rs` (kể cả test) của kernel, testkit, binary, host và module; bỏ dòng chú thích `//`.

use std::fs;

use crate::boundaries::{Violation, rust_files};
use crate::workspace::{Role, Workspace};

/// Tên của đường cũ.
const OLD_NAMES: [&str; 3] = ["MigrationTrait", "MigrationName", "SchemaManager"];

/// Vi phạm `migration-legacy` của mọi crate trừ macro và công cụ.
pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for package in &workspace.packages {
        if !matches!(
            package.role,
            Role::Kernel | Role::Module | Role::App | Role::Host | Role::Testkit
        ) {
            continue;
        }
        let root = workspace.root.join(&package.dir);
        for dir in ["src", "tests", "benches"] {
            if !root.join(dir).is_dir() {
                continue;
            }
            // `rust_files` luôn ghi tiền tố `src/`: đổi thành thư mục đang quét (`tests/…`, `benches/…`).
            for file in rust_files(&root.join(dir))? {
                let file = format!("{dir}{}", file.strip_prefix("src").unwrap_or(&file));
                let text = fs::read_to_string(root.join(&file))
                    .map_err(|error| format!("{}/{file}: {error}", package.dir))?;
                violations.extend(violations_in(&format!("{}/{file}", package.dir), &text));
            }
        }
    }
    Ok(violations)
}

/// Một vi phạm cho mỗi dòng code (không phải chú thích `//`) nhắc một tên cũ như một tên trọn vẹn.
fn violations_in(path: &str, text: &str) -> Vec<Violation> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| mentions(line))
        .map(|(index, _)| Violation {
            rule: "migration-legacy",
            location: format!("{path}:{}", index + 1),
            message: "`MigrationTrait` / `MigrationName` / `SchemaManager` are gone (their signatures exposed \
                      sea-query / SeaORM): write the migration as `autoxide_kernel::migration::Migration` recording \
                      steps in a `Plan` (data steps as `DataStep`)"
                .to_owned(),
        })
        .collect()
}

fn mentions(line: &str) -> bool {
    OLD_NAMES.iter().any(|name| {
        line.match_indices(name).any(|(at, _)| {
            let before = line[..at].chars().next_back();
            let after = line[at + name.len()..].chars().next();
            before.is_none_or(|c| !is_ident(c)) && after.is_none_or(|c| !is_ident(c))
        })
    })
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bat_moi_dong_nhac_ten_cu_bo_chu_thich_va_ten_dai_hon() {
        let text = "use x::SchemaManager;\n// SchemaManager cũ\nasync fn up(&self, m: &SchemaManager) {}\n\
                    struct MySchemaManagerX;\nimpl MigrationTrait for X {}\nimpl Migration for Y {}\n";
        let lines: Vec<String> =
            violations_in("modules/x/src/m.rs", text).into_iter().map(|v| v.location).collect();
        assert_eq!(lines, ["modules/x/src/m.rs:1", "modules/x/src/m.rs:3", "modules/x/src/m.rs:5"]);
    }
}
