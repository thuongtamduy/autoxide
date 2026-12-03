//! Luật `migration-legacy`: đếm chỗ còn viết migration theo đường cũ (`MigrationTrait` + `SchemaManager`, chữ ký lộ
//! kiểu sea-query / SeaORM) thay vì `Migration` + `Plan` của kernel. Mỗi dòng code nhắc `SchemaManager` là một chỗ.
//! Chỗ cũ ghi ở [`BASELINE`], chỉ được giảm: chuyển một migration sang `Plan` thì hạ số / xoá dòng. Danh sách chỉ
//! còn bộ chạy của kernel (`crates/kernel/src/data/migration/`) thì đợt cuối gỡ đường cũ cùng cầu nối.
//!
//! Đếm trong mọi file `.rs` (kể cả test) của kernel, testkit, binary, host và module; bỏ dòng chú thích `//`.

use std::fs;

use crate::boundaries::{Violation, rust_files};
use crate::workspace::{Role, Workspace};

/// Chỗ cũ chờ chuyển (cùng định dạng `security-baseline.txt`).
pub const BASELINE: &str = "xtask/migration-legacy-baseline.txt";

const OLD_NAME: &str = "SchemaManager";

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

/// Một vi phạm cho mỗi dòng code (không phải chú thích `//`) nhắc `SchemaManager` như một tên trọn vẹn.
fn violations_in(path: &str, text: &str) -> Vec<Violation> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| mentions(line))
        .map(|(index, _)| Violation {
            rule: "migration-legacy",
            location: format!("{path}:{}", index + 1),
            message: "a migration written with `MigrationTrait` / `SchemaManager` (old path, its signature exposes \
                      sea-query / SeaORM): write it as `autoxide_kernel::migration::Migration` recording steps in a \
                      `Plan`"
                .to_owned(),
        })
        .collect()
}

fn mentions(line: &str) -> bool {
    line.match_indices(OLD_NAME).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let after = line[at + OLD_NAME.len()..].chars().next();
        before.is_none_or(|c| !is_ident(c)) && after.is_none_or(|c| !is_ident(c))
    })
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dem_moi_dong_nhac_schema_manager_bo_chu_thich_va_ten_dai_hon() {
        let text = "use x::SchemaManager;\n// SchemaManager cũ\nasync fn up(&self, m: &SchemaManager) {}\n\
                    struct MySchemaManagerX;\n";
        let lines: Vec<String> =
            violations_in("modules/x/src/m.rs", text).into_iter().map(|v| v.location).collect();
        assert_eq!(lines, ["modules/x/src/m.rs:1", "modules/x/src/m.rs:3"]);
    }
}
