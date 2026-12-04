//! `cargo autoxide upgrade`: move a module repository written against Autoxide 0.21 to the 1.0 contract.
//!
//! It makes the changes that have exactly one right answer (library paths → kernel paths, `#[utoipa::path]` →
//! `#[endpoint]`, the router of `utoipa_axum` → `routes![…]`, the old `StartContext` getters, `Cargo.toml`
//! dependencies) and lists every place left to change by hand, each with the section of `docs/UPGRADING-1.0.md`
//! that explains it.

// Công cụ đọc văn bản, không biên dịch: đủ cho code đã qua `cargo fmt`; chỗ nó không chắc thì để người viết sửa
// (phát hiện, không đoán). Sau khi chạy, `cargo check` là trọng tài.

mod context;
mod edit;
mod endpoint;
mod findings;
mod manifest;
mod paths;
mod rust;
mod uses;

use std::path::{Path, PathBuf};

pub use edit::Finding;

/// The guide every finding points into, relative to the root of the Autoxide repository.
pub const GUIDE: &str = "docs/UPGRADING-1.0.md";

/// What the command found or changed in one file.
#[derive(Debug)]
pub struct FileResult {
    pub path: PathBuf,
    /// Kinds of change made, with how many times each.
    pub changes: Vec<(&'static str, usize)>,
    /// Places to change by hand.
    pub findings: Vec<Finding>,
    /// The new content, when it differs from the file on disk.
    pub new_text: Option<String>,
}

/// Rewrites one Rust source file; returns the new text and the findings.
pub fn upgrade_rust(raw: &str) -> (String, Vec<Finding>) {
    let outcome = rust::upgrade(raw, false);
    (outcome.text, outcome.log.findings)
}

/// Plans the upgrade of every crate under `dir` (a workspace or one crate); writes nothing.
pub fn plan(dir: &Path) -> Result<Vec<FileResult>, String> {
    let mut manifests = Vec::new();
    collect_manifests(dir, &mut manifests)?;
    if manifests.is_empty() {
        return Err(format!("no Cargo.toml under {}", dir.display()));
    }
    let mut results = Vec::new();
    let mut used_anywhere: Vec<&'static str> = Vec::new();
    let mut workspace_manifests = Vec::new();
    for manifest_path in &manifests {
        let raw = read(manifest_path)?;
        if !raw.contains("[package]") {
            workspace_manifests.push((manifest_path.clone(), raw));
            continue;
        }
        let crate_dir = manifest_path.parent().unwrap_or(dir);
        let mut sources = Vec::new();
        collect_sources(crate_dir, true, &mut sources)?;
        let mut texts = Vec::new();
        let mut lib_text = None;
        for source in sources {
            let original = read(&source)?;
            let is_test = crate::source::is_test_file(&source.to_string_lossy());
            let outcome = rust::upgrade(&original, is_test);
            let new_text = (outcome.text != original).then(|| outcome.text.clone());
            if source.ends_with("src/lib.rs") {
                lib_text = Some(outcome.text.clone());
            }
            results.push(file_result(source, &outcome.log, new_text));
            texts.push(outcome.text);
        }
        let still_used: Vec<&'static str> = manifest::WRAPPED
            .iter()
            .filter(|(_, ident)| texts.iter().any(|text| mentions(text, ident)))
            .map(|(name, _)| *name)
            .collect();
        for name in &still_used {
            if !used_anywhere.contains(name) {
                used_anywhere.push(name);
            }
        }
        // Crate chính thức `autoxide-<module>` lấy tên module từ tên crate; chỉ crate tên khác mới cần khai.
        // Chỉ crate có bảng (`#[derive(Record)]`, hay entity SeaORM sắp thành record) cần khai; tên module đọc ở `src/lib.rs`.
        let has_records = texts
            .iter()
            .any(|text| text.contains("derive(Record") || text.contains("DeriveEntityModel"));
        let module =
            lib_text.as_deref().and_then(module_name).filter(|_| has_records).filter(|module| {
                !raw.contains(&format!("name = \"autoxide-{}\"", module.replace('_', "-")))
            });
        let facts = manifest::Facts {
            still_used: &still_used,
            needs_unstable: texts.iter().any(|text| text.contains("autoxide_kernel::unstable")),
            module: module.as_deref(),
        };
        let mut log = edit::Log::default();
        let new_manifest = manifest::upgrade(&raw, &facts, &mut log);
        let new_text = (new_manifest != raw).then_some(new_manifest);
        results.push(file_result(manifest_path.clone(), &log, new_text));
    }
    for (path, raw) in workspace_manifests {
        let mut log = edit::Log::default();
        let facts =
            manifest::Facts { still_used: &used_anywhere, needs_unstable: false, module: None };
        let new_manifest = manifest::upgrade(&raw, &facts, &mut log);
        let new_text = (new_manifest != raw).then_some(new_manifest);
        results.push(file_result(path, &log, new_text));
    }
    results.extend(sqlite_flags(dir, &manifests));
    results.retain(|result| result.new_text.is_some() || !result.findings.is_empty());
    Ok(results)
}

/// Writes the new content of every changed file.
pub fn write(results: &[FileResult]) -> Result<(), String> {
    for result in results {
        if let Some(text) = &result.new_text {
            if let Some(parent) = result.path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
            }
            std::fs::write(&result.path, text)
                .map_err(|error| format!("cannot write {}: {error}", result.path.display()))?;
        }
    }
    Ok(())
}

fn file_result(path: PathBuf, log: &edit::Log, new_text: Option<String>) -> FileResult {
    let mut changes: Vec<(&'static str, usize)> = Vec::new();
    for change in &log.changes {
        match changes.iter_mut().find(|(known, _)| known == change) {
            Some((_, count)) => *count += 1,
            None => changes.push((change, 1)),
        }
    }
    // Cùng một lời nhắn nhiều dòng trong một file: giữ dòng đầu, ghi số dòng còn lại.
    let mut findings: Vec<Finding> = Vec::new();
    let mut sorted = log.findings.clone();
    sorted.sort_by_key(|finding| finding.line);
    let mut repeats: Vec<usize> = Vec::new();
    for finding in sorted {
        match findings
            .iter()
            .position(|kept| kept.section == finding.section && kept.message == finding.message)
        {
            Some(index) => repeats[index] += 1,
            None => {
                findings.push(finding);
                repeats.push(0);
            }
        }
    }
    for (finding, more) in findings.iter_mut().zip(repeats) {
        if more > 0 {
            finding.message.push_str(&format!(" (also on {more} later line(s) of this file)"));
        }
    }
    FileResult { path, changes, findings, new_text }
}

/// `ident::` hay `use ident` ở đâu đó trong file (đủ để quyết giữ phụ thuộc; comment có nhắc cũng giữ — phía an toàn).
fn mentions(text: &str, ident: &str) -> bool {
    crate::source::find_word(text, ident)
        .into_iter()
        .any(|at| text[at + ident.len()..].starts_with("::") && !text[..at].ends_with("::"))
}

/// Tên module trong `Manifest::new("…"` hay hàm cũ `fn name(&self) -> &'static str { "…" }`.
fn module_name(text: &str) -> Option<String> {
    let quoted = |rest: &str| -> Option<String> {
        let rest = rest.trim_start().strip_prefix('"')?;
        let end = rest.find('"')?;
        let name = &rest[..end];
        name.bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            .then(|| name.to_owned())
    };
    if let Some(at) = text.find("Manifest::new(") {
        return quoted(&text[at + "Manifest::new(".len()..]);
    }
    let at = text.find("fn name(&self) -> &'static str")?;
    let rest = &text[at..];
    quoted(&rest[rest.find('{')? + 1..])
}

/// `.cargo/config.toml` ở gốc workspace bật QPSG cho SQLite đóng gói (`autoxide doctor` cảnh báo khi thiếu).
fn sqlite_flags(dir: &Path, manifests: &[PathBuf]) -> Option<FileResult> {
    let root =
        manifests.iter().find(|path| read(path).is_ok_and(|raw| raw.contains("[workspace]")))?;
    let config = root.parent().unwrap_or(dir).join(".cargo/config.toml");
    match std::fs::read_to_string(&config) {
        Ok(text) if text.contains("SQLITE_ENABLE_QPSG") => None,
        Ok(_) => Some(FileResult {
            path: config,
            changes: Vec::new(),
            findings: vec![Finding {
                line: 1,
                section: "dependencies",
                message: "add `LIBSQLITE3_FLAGS = \"-DSQLITE_ENABLE_QPSG\"` under `[env]`".to_owned(),
            }],
            new_text: None,
        }),
        Err(_) => Some(FileResult {
            path: config,
            changes: vec![("`.cargo/config.toml` with the SQLite build flag created", 1)],
            findings: Vec::new(),
            new_text: Some(
                "# Build the bundled SQLite with the query planner stability guarantee (QPSG), as Autoxide does:\n\
                 # without it SQLite re-compiles statements on every run. `autoxide doctor` warns when it is missing.\n\
                 [env]\nLIBSQLITE3_FLAGS = \"-DSQLITE_ENABLE_QPSG\"\n"
                    .to_owned(),
            ),
        }),
    }
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn skipped(name: &str) -> bool {
    name == "target" || name.starts_with('.')
}

fn collect_manifests(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let manifest = dir.join("Cargo.toml");
    if manifest.is_file() {
        out.push(manifest);
    }
    for entry in entries(dir)? {
        if entry.is_dir() && !entry.file_name().is_some_and(|name| skipped(&name.to_string_lossy()))
        {
            collect_manifests(&entry, out)?;
        }
    }
    Ok(())
}

/// File `.rs` của một crate (không đi vào crate con có `Cargo.toml` riêng).
fn collect_sources(dir: &Path, top: bool, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if !top && dir.join("Cargo.toml").is_file() {
        return Ok(());
    }
    for entry in entries(dir)? {
        let name =
            entry.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        if entry.is_dir() {
            if !skipped(&name) {
                collect_sources(&entry, false, out)?;
            }
        } else if name.ends_with(".rs") {
            out.push(entry);
        }
    }
    Ok(())
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|error| format!("cannot read {}: {error}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_ten_module() {
        assert_eq!(
            module_name("Manifest::new(\"bookmarks\", \"…\")").as_deref(),
            Some("bookmarks")
        );
        assert_eq!(
            module_name("fn name(&self) -> &'static str {\n        \"reading_lists\"\n    }")
                .as_deref(),
            Some("reading_lists")
        );
        assert_eq!(module_name("fn other() {}"), None);
    }
}

// Đầu vào thật: `examples/external-module/bookmarks/src/{http,lib}.rs` của tag v0.21.0.
#[cfg(test)]
mod fixtures {
    use super::*;

    #[test]
    fn http_cua_v0_21_thanh_hop_dong_moi() {
        let (text, findings) = upgrade_rust(include_str!("upgrade/fixtures/http-0.21.rs.txt"));
        assert_eq!(findings, Vec::new());
        for gone in [
            "utoipa",
            "axum",
            "validator",
            "OpenApiRouter",
            "operation_id",
            "security((",
            "StatusCode",
        ] {
            assert!(!text.contains(gone), "{gone} còn trong:\n{text}");
        }
        assert_eq!(text.matches("#[endpoint(").count(), 4);
        assert_eq!(text.matches("permission = \"bookmarks.read\"").count(), 2);
        assert_eq!(text.matches("permission = \"bookmarks.write\"").count(), 2);
        assert!(
            text.contains(
                "routes![list_bookmarks, create_bookmark, get_bookmark, delete_bookmark]"
            )
        );
        assert!(text.contains("-> Result<NoContent, Error>") && text.contains("Ok(NoContent)"));
        for import in [
            "use autoxide_kernel::http::endpoint;",
            "use autoxide_kernel::routes;",
            "use autoxide_kernel::http::{Path, Query, State};",
            "use autoxide_kernel::http::Schema;",
            "use autoxide_kernel::http::NoContent;",
        ] {
            assert!(text.contains(import), "thiếu {import}");
        }
        // Chạy lại không đổi gì nữa.
        assert_eq!(upgrade_rust(&text).0, text);
    }

    #[test]
    fn lib_cua_v0_21_doi_getter_va_liet_ke_ham_cu() {
        let (text, findings) = upgrade_rust(include_str!("upgrade/fixtures/lib-0.21.rs.txt"));
        assert!(text.contains("context.kernel::<autoxide_kernel::event::Outbox>()?"));
        assert!(text.contains("use autoxide_kernel::http::Routes;"));
        let old: Vec<&str> = findings
            .iter()
            .filter(|finding| finding.section == "module-trait")
            .map(|finding| finding.message.split('`').nth(1).unwrap_or(""))
            .collect();
        assert_eq!(
            old,
            [
                "Module::name",
                "Module::description",
                "Module::depends_on",
                "Module::migrations",
                "Module::permissions",
                "Module::events",
                "Module::translations",
                "Module::subscriptions",
                "Module::jobs",
                "Module::schedules",
                "Module::routes",
                "Module::tools",
            ]
        );
    }
}
