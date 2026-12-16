//! Luật `permission-prefix`: tên permission module khai (`Permission::new("<tên>", …)`, `ScopedPermission::new(…)`) bắt
//! đầu bằng `<module>.` — `notes.write` của module `notes` (CLAUDE.md, luật kiến trúc 7). Permission là hợp đồng với
//! người quản trị (gán role, API key, MCP): tên không theo module thì hai module có thể trùng tên, và người đọc danh
//! sách permission không biết module nào đòi nó. Kernel không kiểm tên lúc khởi động, nên đây là chỗ duy nhất chặn.
//!
//! Đọc văn bản qua `source.rs` (bỏ comment, chuỗi, phần test): chỉ xét lời gọi có chuỗi nguyên văn ngay sau `(`; tên
//! dựng từ hằng hay biến thì không nhận ra. Dùng chung cho `cargo xtask check` và `cargo autoxide check`.

use crate::boundaries::{Violation, rust_files};
use crate::source::{Source, is_test_file};
use crate::workspace::{Role, Workspace};

const CALL: &str = "Permission::new(";

/// Vi phạm của mọi module trong `workspace`.
pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for package in workspace.packages.iter().filter(|package| package.role == Role::Module) {
        // Thư mục module là `modules/<tên>`: tên module là phần cuối (với module ngoài repo, `cargo autoxide check`
        // dựng đúng dạng này).
        let module = package.dir.rsplit('/').next().unwrap_or(&package.dir);
        let crate_dir = workspace.root.join(&package.dir);
        for file in rust_files(&crate_dir.join("src"))? {
            if is_test_file(&file) {
                continue;
            }
            let text = std::fs::read_to_string(crate_dir.join(&file))
                .map_err(|error| format!("{}/{file}: {error}", package.dir))?;
            violations.extend(check_text(module, &format!("{}/{file}", package.dir), &text));
        }
    }
    Ok(violations)
}

/// Phần không đọc đĩa của [`check`], để test được.
pub fn check_text(module: &str, file: &str, text: &str) -> Vec<Violation> {
    let source = Source::new(text);
    let prefix = format!("{module}.");
    let mut violations = Vec::new();
    for (start, _) in source.code.match_indices(CALL) {
        let after = start + CALL.len();
        // Chuỗi đã che trong `code` nên đọc tên ở bản nguyên văn (cùng vị trí).
        let Some(literal) = source.raw[after..].trim_start().strip_prefix('"') else { continue };
        let Some(name) = literal.split('"').next() else { continue };
        if !name.starts_with(&prefix) {
            violations.push(Violation {
                rule: "permission-prefix",
                location: format!("{file}:{}", source.line_of(start)),
                message: format!(
                    "permission `{name}` of module `{module}` must be named `{module}.<action>` (e.g. \
                     `{module}.read`): the name is what administrators grant"
                ),
            });
        }
    }
    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_khong_co_tien_to_module_bi_bao() {
        let text = "pub const READ: Permission = Permission::new(\"notes.read\", \"Read.\");\n\
                    pub const BAD: Permission = Permission::new(\"write\", \"Write.\");\n\
                    pub const OTHER: Permission = ScopedPermission::new(\n    \"tasks.read\",\n    \"Read.\",\n);\n";
        let found = check_text("notes", "modules/notes/src/permissions.rs", text);
        let at: Vec<&str> = found.iter().map(|violation| violation.location.as_str()).collect();
        assert_eq!(
            at,
            ["modules/notes/src/permissions.rs:2", "modules/notes/src/permissions.rs:3"],
            "{found:?}"
        );
        assert!(
            found[0].message.contains("`write`") && found[0].message.contains("`notes.<action>`")
        );
    }

    #[test]
    fn ten_theo_hang_hay_trong_test_va_comment_khong_xet() {
        let text = "// Permission::new(\"x\", \"y\")\nconst A: Permission = Permission::new(NAME, \"Read.\");\n\
                    #[cfg(test)]\nmod tests {\n    const T: Permission = Permission::new(\"shop.read\", \"R.\");\n}\n";
        assert!(check_text("notes", "a.rs", text).is_empty());
        // Tên chỉ khớp phần đầu của tên module (`notes_extra`) không tính là tiền tố `notes.`.
        let text = "const A: Permission = Permission::new(\"notes_extra.read\", \"R.\");\n";
        assert_eq!(check_text("notes", "a.rs", text).len(), 1);
    }
}
