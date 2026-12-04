//! `Cargo.toml`: bỏ thư viện module không còn khai, bật feature `unstable` của kernel khi code dùng
//! `autoxide_kernel::unstable`, khai `[package.metadata.autoxide] module = "…"` cho `#[derive(Record)]`.
//! Sửa theo dòng, không viết lại cả file: giữ comment và thứ tự của tác giả.

use super::edit::Log;

/// Thư viện mà 1.0 bọc trong kernel: tên trong `Cargo.toml` và tên trong code.
pub(crate) const WRAPPED: [(&str, &str); 8] = [
    ("async-trait", "async_trait"),
    ("axum", "axum"),
    ("sea-orm", "sea_orm"),
    ("sea-query", "sea_query"),
    ("utoipa", "utoipa"),
    ("utoipa-axum", "utoipa_axum"),
    ("validator", "validator"),
    ("jiff", "jiff"),
];

/// Bảng `[…]` chứa dòng thứ `index`.
fn table_of(lines: &[&str], index: usize) -> String {
    lines[..=index]
        .iter()
        .rev()
        .find(|line| line.trim_start().starts_with('['))
        .map(|line| line.trim().to_owned())
        .unwrap_or_default()
}

/// Tên phụ thuộc mà dòng khai (`name = …` hay `name.workspace = true`).
fn dependency_name(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let end =
        trimmed.find(|char: char| !(char.is_ascii_alphanumeric() || char == '-' || char == '_'))?;
    let rest = trimmed[end..].trim_start();
    (end > 0 && (rest.starts_with('=') || rest.starts_with(".workspace")))
        .then_some(&trimmed[..end])
}

/// Đầu vào của một lần sửa `Cargo.toml`.
pub(crate) struct Facts<'a> {
    /// Thư viện (tên trong `Cargo.toml`) còn được dùng: trong crate (bảng phụ thuộc của crate) hay ở bất kỳ crate
    /// nào (bảng `[workspace.dependencies]`).
    pub(crate) still_used: &'a [&'a str],
    pub(crate) needs_unstable: bool,
    /// Tên module mà crate chứa (đọc từ `Manifest::new("…")`).
    pub(crate) module: Option<&'a str>,
}

pub(crate) fn upgrade(raw: &str, facts: &Facts<'_>, log: &mut Log) -> String {
    let lines: Vec<&str> = raw.split_inclusive('\n').collect();
    let mut out = String::with_capacity(raw.len());
    let mut has_metadata = false;
    let mut package_end = None;
    for (index, line) in lines.iter().enumerate() {
        let table = table_of(&lines, index);
        if table == "[package.metadata.autoxide]" {
            has_metadata = true;
        }
        if table == "[package]" {
            package_end = Some(out.len() + line.len());
        }
        let is_dependency_table = matches!(
            table.as_str(),
            "[dependencies]"
                | "[dev-dependencies]"
                | "[build-dependencies]"
                | "[workspace.dependencies]"
        );
        let name = if is_dependency_table && !line.trim_start().starts_with('[') {
            dependency_name(line)
        } else {
            None
        };
        if let Some(name) = name {
            if WRAPPED.iter().any(|(wrapped, _)| *wrapped == name)
                && !facts.still_used.contains(&name)
            {
                if line.contains('{') && !line.contains('}') {
                    log.finding(
                        raw,
                        raw.find(line.trim()).unwrap_or(0),
                        "dependencies",
                        format!("remove the dependency `{name}` (written over several lines, so not removed here)"),
                    );
                } else {
                    log.change("dependency the kernel now wraps removed");
                    continue;
                }
            }
            if name == "autoxide-kernel"
                && facts.needs_unstable
                && table != "[workspace.dependencies]"
            {
                out.push_str(&with_unstable(line, log));
                continue;
            }
        }
        out.push_str(line);
    }
    if let (Some(module), false, Some(at)) = (facts.module, has_metadata, package_end) {
        let section = format!(
            "\n# The module this crate holds; `#[derive(Record)]` checks that its tables are named `{module}_…`.\n\
             [package.metadata.autoxide]\nmodule = \"{module}\"\n"
        );
        // Sau dòng cuối có nội dung của bảng `[package]`.
        let at = out[..at].trim_end().len() + 1;
        out.insert_str(at.min(out.len()), &section);
        log.change("`[package.metadata.autoxide] module` added");
    }
    out
}

/// Thêm `unstable` vào feature của dòng `autoxide-kernel`.
fn with_unstable(line: &str, log: &mut Log) -> String {
    if line.contains("\"unstable\"") {
        return line.to_owned();
    }
    let newline = if line.ends_with('\n') { "\n" } else { "" };
    let body = line.trim_end();
    let indent = &line[..line.len() - line.trim_start().len()];
    let changed = if body.trim_start().starts_with("autoxide-kernel.workspace") {
        format!("{indent}autoxide-kernel = {{ workspace = true, features = [\"unstable\"] }}")
    } else if let Some(at) = body.find("features = [") {
        let at = at + "features = [".len();
        format!("{}\"unstable\", {}", &body[..at], &body[at..])
    } else if let Some(close) = body.rfind('}') {
        format!("{}, features = [\"unstable\"] {}", body[..close].trim_end(), &body[close..])
    } else {
        // `autoxide-kernel = "x.y"` hay dòng lạ: không đoán.
        return line.to_owned();
    };
    log.change("`autoxide-kernel` feature `unstable` turned on (the code uses `autoxide_kernel::unstable`)");
    format!("{changed}{newline}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bo_thu_vien_bat_unstable_khai_module() {
        let raw = "[package]\nname = \"acme-bookmarks\"\nversion.workspace = true\n\n[dependencies]\n\
                   async-trait.workspace = true\nautoxide-kernel.workspace = true\naxum.workspace = true\n\
                   serde.workspace = true\nutoipa = \"6.0\"\n\n[dev-dependencies]\nautoxide-testkit.workspace = true\n";
        let mut log = Log::default();
        let facts = Facts { still_used: &[], needs_unstable: true, module: Some("bookmarks") };
        assert_eq!(
            upgrade(raw, &facts, &mut log),
            "[package]\nname = \"acme-bookmarks\"\nversion.workspace = true\n\n\
             # The module this crate holds; `#[derive(Record)]` checks that its tables are named `bookmarks_…`.\n\
             [package.metadata.autoxide]\nmodule = \"bookmarks\"\n\n[dependencies]\n\
             autoxide-kernel = { workspace = true, features = [\"unstable\"] }\nserde.workspace = true\n\n\
             [dev-dependencies]\nautoxide-testkit.workspace = true\n"
        );
    }

    #[test]
    fn giu_thu_vien_con_dung_va_them_feature() {
        let raw = "[workspace.dependencies]\naxum = \"0.8\"\nsea-orm = { version = \"2.0\", features = [\"macros\"] }\n\
                   [dependencies]\nautoxide-kernel = { path = \"../k\", features = [\"x\"] }\n";
        let mut log = Log::default();
        let facts = Facts { still_used: &["axum"], needs_unstable: true, module: None };
        assert_eq!(
            upgrade(raw, &facts, &mut log),
            "[workspace.dependencies]\naxum = \"0.8\"\n[dependencies]\n\
             autoxide-kernel = { path = \"../k\", features = [\"unstable\", \"x\"] }\n"
        );
    }
}
