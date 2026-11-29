//! Luật `migration-safety` (bước 71 G3, D-20261128-migration-safety): migration **chưa phát hành** không được làm hỏng
//! bản đang chạy trong lúc nâng cấp (bản cũ và bản mới chạy song song sau bước mở rộng) hay làm `rollback` mất dữ liệu,
//! trừ khi ghi rõ đó là bước thu hẹp của mở rộng–thu hẹp (expand–contract).
//!
//! Trong `up` của migration mới, chặn:
//! - xoá bảng (`drop_table`, `Table::drop()`), xoá cột (`drop_column`);
//! - đổi tên bảng hay cột (`rename_table`, `Table::rename()`, `rename_column`);
//! - thêm cột NOT NULL không có giá trị mặc định (`add_column` với `.not_null()` hay helper `schema::<kiểu>` không có
//!   đuôi `_null`, mà không có `.default(`) — bảng đã có dòng thì câu lệnh hỏng, hay bản cũ ghi dòng mới thì hỏng;
//! - đổi cột thành NOT NULL (`modify_column` với `.not_null()`);
//! - SQL viết tay có `DROP TABLE`, `DROP COLUMN`, `RENAME`.
//!
//! Chỗ cố ý (bước thu hẹp, bảng vừa tạo trong cùng migration chưa có dòng…) ghi `// migration-safety: <lý do>` ở dòng
//! đó hay trong khối comment liền trên. Bước thu hẹp đánh dấu `irreversible` thì ghi ở mục changelog "cần làm khi nâng
//! cấp" (D-20261126-upgrade-rollback).
//!
//! Module không có trong bảng phát hành (module mẫu `notes`, không nằm trong image phát hành) thì mọi migration của nó
//! luôn tính là chưa phát hành: thêm vào đó vẫn phải theo luật này.
//!
//! "Chưa phát hành" = tên `<module>/<tên>` chưa có trong `crates/app/migration-releases.json` (ghi lúc phát hành): migration
//! đã phát hành không bao giờ bị sửa, nên không cần danh sách chỗ cũ. Đọc văn bản (`source.rs`), không phải trình biên
//! dịch: migration gọi hàm phụ cho phần thân thì không thấy — đây là lưới chặn lỗi vô ý.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::boundaries::{Violation, rust_files};
use crate::source::{Source, enclosing_block_end, expression_end, find_word};
use crate::workspace::{Role, Workspace};

const RULE: &str = "migration-safety";
const MARKER: &str = "migration-safety:";
const RELEASES: &str = "crates/app/migration-releases.json";

pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let released = released(&workspace.root)?;
    let mut violations = Vec::new();
    for package in &workspace.packages {
        let module = match package.role {
            Role::Kernel => "kernel".to_owned(),
            Role::Module => package.dir.rsplit('/').next().unwrap_or_default().to_owned(),
            _ => continue,
        };
        let root = workspace.root.join(&package.dir);
        for file in rust_files(&root.join("src"))? {
            let text = fs::read_to_string(root.join(&file))
                .map_err(|error| format!("{}/{file}: {error}", package.dir))?;
            if !text.contains("MigrationTrait for") {
                continue;
            }
            let location = format!("{}/{file}", package.dir);
            violations.extend(violations_in(&location, &text, |name| {
                released.contains(&format!("{module}/{name}"))
            }));
        }
    }
    Ok(violations)
}

/// Mọi `<module>/<tên>` đã phát hành.
fn released(root: &Path) -> Result<BTreeSet<String>, String> {
    let text =
        fs::read_to_string(root.join(RELEASES)).map_err(|error| format!("{RELEASES}: {error}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("{RELEASES}: {error}"))?;
    Ok(value
        .get("introduced")
        .and_then(serde_json::Value::as_object)
        .map(|introduced| introduced.keys().cloned().collect())
        .unwrap_or_default())
}

/// Vi phạm trong một file; `is_released(tên)`: migration đã phát hành (bỏ qua).
fn violations_in(location: &str, text: &str, is_released: impl Fn(&str) -> bool) -> Vec<Violation> {
    let source = Source::new(text);
    let mut violations = Vec::new();
    for start in impl_blocks(&source.code, "MigrationTrait") {
        let Some(name) = migration_name(&source, type_of_impl(&source.code, start)) else {
            continue;
        };
        if is_released(&name) {
            continue;
        }
        let end = enclosing_block_end(&source.code, block_open(&source.code, start) + 1);
        let Some((body_start, body_end)) = up_body(&source.code, start, end) else {
            continue;
        };
        for (offset, problem) in problems(&source, body_start, body_end) {
            let line = source.line_of(offset);
            if source.has_marker(line, MARKER) {
                continue;
            }
            violations.push(Violation {
                rule: RULE,
                location: format!("{location}:{line}"),
                message: format!(
                    "migration `{name}` (not released yet) {problem}: an older release running next to this one, \
                     or a rollback, breaks or loses data. Split it into expand then contract (add the new shape, \
                     move the data, drop the old shape in a later release), or mark a deliberate contract step \
                     with `// migration-safety: <why>`"
                ),
            });
        }
    }
    violations
}

/// Vị trí đầu mỗi `impl <tên trait> for` trong bản đã che.
fn impl_blocks(code: &str, trait_name: &str) -> Vec<usize> {
    find_word(code, "impl")
        .into_iter()
        .filter(|&at| {
            let rest = code[at + 4..].trim_start();
            rest.strip_prefix(trait_name)
                .is_some_and(|after| after.trim_start().starts_with("for "))
        })
        .collect()
}

/// Tên kiểu sau `for` của khối `impl` bắt đầu ở `start`.
fn type_of_impl(code: &str, start: usize) -> &str {
    let open = block_open(code, start);
    let header = &code[start..open];
    let after = header.rsplit_once(" for ").map_or("", |(_, ty)| ty.trim());
    after.split(|c: char| c == '<' || c.is_whitespace()).next().unwrap_or("")
}

fn block_open(code: &str, start: usize) -> usize {
    code[start..].find('{').map_or(code.len(), |at| start + at)
}

/// Tên migration: chuỗi trả về trong `impl MigrationName for <ty>` cùng file. Không có (tên tính lúc chạy) thì `None`.
fn migration_name(source: &Source, ty: &str) -> Option<String> {
    if ty.is_empty() {
        return None;
    }
    impl_blocks(&source.code, "MigrationName").into_iter().find_map(|start| {
        if type_of_impl(&source.code, start) != ty {
            return None;
        }
        let open = block_open(&source.code, start);
        let end = enclosing_block_end(&source.code, open + 1);
        let body = &source.raw[open..end];
        let quoted = body.split('"').nth(1)?;
        let valid = quoted.len() > 6
            && quoted.as_bytes()[0].is_ascii_lowercase()
            && quoted.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        valid.then(|| quoted.to_owned())
    })
}

/// Thân `async fn up(` trong khối `impl` [start, end).
fn up_body(code: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let at = find_word(&code[start..end], "up").into_iter().map(|offset| start + offset).find(
        |&offset| code[..offset].trim_end().ends_with("fn") && code[offset + 2..].starts_with('('),
    )?;
    let open = block_open(code, at);
    Some((open, enclosing_block_end(code, open + 1)))
}

/// (vị trí, mô tả) của mỗi thao tác không an toàn trong [start, end).
fn problems(source: &Source, start: usize, end: usize) -> Vec<(usize, String)> {
    let code = &source.code[start..end];
    let mut found = Vec::new();
    let mut push = |offset: usize, problem: &str| found.push((start + offset, problem.to_owned()));
    for (word, problem) in [
        ("drop_table", "drops a table"),
        ("drop_column", "drops a column"),
        ("rename_table", "renames a table"),
        ("rename_column", "renames a column"),
    ] {
        for offset in find_word(code, word) {
            push(offset, problem);
        }
    }
    for (pattern, problem) in
        [("Table::drop()", "drops a table"), ("Table::rename()", "renames a table")]
    {
        for (offset, _) in code.match_indices(pattern) {
            // `.drop_table(Table::drop()…)` đã tính ở `drop_table`.
            if !code[..offset].trim_end().ends_with("drop_table(") {
                push(offset, problem);
            }
        }
    }
    for name in ["add_column", "add_column_if_not_exists"] {
        for offset in find_word(code, name) {
            let argument = &code[offset..expression_end(code, offset + name.len() + 1)];
            if adds_required_column(argument) {
                push(offset, "adds a NOT NULL column without a default");
            }
        }
    }
    for offset in find_word(code, "modify_column") {
        let argument = &code[offset..expression_end(code, offset + "modify_column(".len())];
        if argument.contains(".not_null()") {
            push(offset, "makes a column NOT NULL");
        }
    }
    // SQL viết tay: bản `code` đã che chuỗi, đọc bản nguyên văn.
    let raw = source.raw[start..end].to_ascii_uppercase();
    for (pattern, problem) in [
        ("DROP TABLE", "drops a table (SQL)"),
        ("DROP COLUMN", "drops a column (SQL)"),
        ("RENAME ", "renames a table or column (SQL)"),
    ] {
        for (offset, _) in raw.match_indices(pattern) {
            // Chỉ trong chuỗi SQL: ngoài chuỗi bản `code` còn nguyên chữ (đã xét ở trên); chỗ bị che mà dòng có `//`
            // đứng trước là comment ("rename " trong lời giải thích), bỏ qua.
            if source.code.as_bytes()[start + offset] == b' '
                && !in_line_comment(&source.raw, start + offset)
            {
                push(offset, problem);
            }
        }
    }
    found.sort();
    found
}

/// Vị trí `at` nằm sau `//` trên cùng dòng (comment dòng). Chuỗi SQL có `//` trước chữ cần tìm thì hiếm; khi ấy luật
/// bỏ sót, không báo nhầm.
fn in_line_comment(raw: &str, at: usize) -> bool {
    let line_start = raw[..at].rfind('\n').map_or(0, |index| index + 1);
    raw[line_start..at].contains("//")
}

/// Đối số của `add_column(…)` (hay `add_column_if_not_exists(…)`) là cột NOT NULL không có mặc định.
fn adds_required_column(argument: &str) -> bool {
    if argument.contains(".default(") || argument.contains(".null()") {
        return false;
    }
    if argument.contains(".not_null()") {
        return true;
    }
    // Helper `schema::<kiểu>(…)`: không có đuôi `_null` là NOT NULL.
    argument.match_indices("schema::").any(|(at, _)| {
        let rest = &argument[at + "schema::".len()..];
        let helper: String =
            rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        !helper.is_empty() && !helper.ends_with("_null")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"
use autoxide_kernel::migration::prelude::*;

pub(super) struct Expand;

impl MigrationName for Expand {
    fn name(&self) -> &str {
        "m0007_expand"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Expand {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(Table::alter().table("x_items").add_column(schema::string_len_null("a", 10)).to_owned())
            .await?;
        manager
            .alter_table(Table::alter().table("x_items").add_column(schema::integer("b").default(0)).to_owned())
            .await?;
        manager
            .alter_table(Table::alter().table("x_items").add_column(schema::string("c")).to_owned())
            .await?;
        manager.alter_table(Table::alter().table("x_items").drop_column("d").to_owned()).await?;
        // migration-safety: bước thu hẹp, cột `e` thay bằng `a` từ 0.19.0
        manager.alter_table(Table::alter().table("x_items").drop_column("e").to_owned()).await?;
        manager.get_connection().execute_unprepared("ALTER TABLE x_items RENAME COLUMN f TO g").await?;
        // Comment có chữ rename to, drop table: không phải SQL.
        manager
            .alter_table(Table::alter().table("x_items").add_column_if_not_exists(schema::text("h")).to_owned())
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("x_items").to_owned()).await
    }
}
"#;

    fn messages(released: bool) -> Vec<String> {
        violations_in("modules/x/src/migration/expand.rs", FILE, |name| {
            released && name == "m0007_expand"
        })
        .into_iter()
        .map(|violation| format!("{} {}", violation.location, violation.message))
        .collect()
    }

    #[test]
    fn bat_thao_tac_khong_an_toan_trong_up_cua_migration_moi() {
        let found = messages(false);
        assert_eq!(found.len(), 4, "{found:#?}");
        assert!(
            found[0].contains(":22 ") && found[0].contains("adds a NOT NULL column"),
            "{found:#?}"
        );
        assert!(found[1].contains(":24 ") && found[1].contains("drops a column"), "{found:#?}");
        assert!(found[2].contains(":27 ") && found[2].contains("renames"), "{found:#?}");
        assert!(
            found[3].contains(":30 ") && found[3].contains("adds a NOT NULL column"),
            "{found:#?}"
        );
    }

    #[test]
    fn bo_qua_migration_da_phat_hanh_va_phan_down() {
        assert!(messages(true).is_empty());
    }

    #[test]
    fn cot_not_null() {
        assert!(adds_required_column("add_column(schema::string(\"c\"))"));
        assert!(adds_required_column("add_column(ColumnDef::new(\"c\").integer().not_null())"));
        assert!(!adds_required_column("add_column(schema::string(\"c\").default(\"\"))"));
        assert!(!adds_required_column("add_column(schema::text_null(\"c\"))"));
    }
}
