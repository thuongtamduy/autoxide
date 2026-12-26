//! `cargo autoxide check [<thư mục>]`: chạy các luật của
//! `cargo xtask check` áp cho MỘT module trên một crate nằm NGOÀI workspace core — module ở repo riêng của người khác.
//!
//! Chỉ chạy luật đọc mã nguồn của chính module: bề mặt crate, route, handler không chạm database,
//! lint không bị nới, cấu hình qua `ConfigReader`, câu SQL viết tay, bản dịch, `tenant_id` của
//! entity, lọc theo khách, tool MCP theo phạm vi, migration cũ, feature `unstable`, nhãn số đo, khoá theo
//! địa chỉ, kiểm quyền trước khi đọc trang, permission theo nút, độ dài file, thư viện database gọi thẳng. Luật nào áp
//! được và luật nào không (kèm lý do): bảng trong `docs/MODULE_GUIDE.md`. Luật về bố cục workspace (license chung, vị trí
//! crate, một chương trình test) là quy ước của repo core, không áp cho người ngoài. Luật nằm trong
//! cấu trúc database (sở hữu bảng, foreign key, index) do test của testkit kiểm, không ở đây. Luật so REST với MCP
//! (`mcp-parity`) cần tài liệu của máy chủ đã dựng: `server_documents.rs`.
//!
//! Các luật đều tính đường dẫn từ `<gốc workspace>/modules/<tên>`. Thay vì sửa từng luật, lệnh này
//! dựng một gốc tạm có đúng một symlink `modules/<tên>` trỏ tới crate cần kiểm, rồi đổi đường dẫn
//! trong thông báo về đường dẫn người dùng đã gõ.

use std::path::{Path, PathBuf};

use crate::boundaries::{self, Violation};
use crate::workspace::{Package, Role, Workspace};
use crate::{i18n, mcp_principal, tenancy, tenant_scope};

/// Kiểm crate ở `dir`. Trả về tên module và các vi phạm.
pub fn check(dir: &Path) -> Result<(String, Vec<Violation>), String> {
    let dir =
        dir.canonicalize().map_err(|error| format!("cannot open {}: {error}", dir.display()))?;
    let lib = dir.join("src/lib.rs");
    let text = std::fs::read_to_string(&lib)
        .map_err(|error| format!("cannot read {}: {error}", lib.display()))?;
    let module = module_name(&text).ok_or_else(|| {
        format!(
            "{}: no `fn name(&self) -> &'static str {{ \"…\" }}` of the `Module` implementation \
             found; it must be in src/lib.rs",
            lib.display()
        )
    })?;
    let root = TempRoot::new(&dir, &module)?;
    // `cargo metadata` không đọc được crate (không nằm trong workspace hợp lệ, vd module sinh cho repo core mà đặt ngoài
    // nó): bỏ các luật đọc phụ thuộc và tên crate, không dừng cả lệnh; bước `compile-alone` báo manifest hỏng.
    let found = this_package(&dir).ok();
    let package = Package {
        name: module.clone(),
        license: None,
        dir: format!("modules/{module}"),
        role: Role::Module,
        deps: found.as_ref().map(|(package, _)| package.deps.clone()).unwrap_or_default(),
    };
    let mut violations = boundaries::check_external_dependencies(&package);
    if let Some((found, _)) = &found {
        violations.extend(metadata_name(&dir, &found.name, &module)?);
    }
    let workspace = Workspace { root: root.0.clone(), packages: vec![package] };
    violations.extend(boundaries::check_external_module(&workspace)?);
    violations.extend(i18n::check_translations(&workspace)?);
    violations.extend(tenancy::check_entities(&workspace)?);
    // Luật nguồn của `cargo xtask check` mà module ngoài repo cũng chịu: cùng mã, hàm `check_workspace` /
    // `check_external` chạy trên `workspace` một crate này thay vì đọc cả repo core (bảng luật ở docs/MODULE_GUIDE.md,
    // "Rules `cargo autoxide check` runs").
    violations.extend(crate::migration_legacy::check(&workspace)?);
    violations.extend(crate::program_name::check(&workspace)?);
    violations.extend(crate::unstable_feature::check(&workspace)?);
    violations.extend(crate::library_layer::check_external(&workspace)?);
    violations.extend(crate::metric_labels::check_workspace(&workspace)?);
    violations.extend(crate::address_keys::check_workspace(&workspace)?);
    violations.extend(crate::permission_first::check_workspace(&workspace)?);
    violations.extend(crate::permission_prefix::check(&workspace)?);
    violations.extend(crate::scoped_check::check_workspace(&workspace)?);
    violations.extend(crate::file_length::check_workspace(&workspace)?);
    violations.extend(tenant_scope::check(&workspace)?);
    violations.extend(mcp_principal::check(&workspace)?);
    // Đường riêng của kernel (`__private`, hàm dựng ẩn của lớp HTTP): module ngoài repo cũng không được gọi.
    violations.extend(crate::library_layer::check_private_paths(&workspace)?);
    // Hạng nội bộ của kernel (`autoxide_kernel::host`): chỉ `autoxide-host` dùng.
    violations.extend(crate::host_tier::check(&workspace)?);
    // `modules/<tên>/src/x.rs:12` → `src/x.rs:12`, tính từ crate người dùng chỉ.
    let prefix = format!("modules/{module}/");
    for violation in &mut violations {
        violation.location = violation.location.replace(&prefix, "");
        violation.message = violation.message.replace(&prefix, "");
    }
    Ok((module, violations))
}

/// Luật `module-name`: tên module mà `#[derive(Record)]` dùng làm tiền tố bảng phải là tên trong `Manifest::new`. Macro
/// lấy tên như sau: crate `autoxide-<x>` là `<x>` (`-` thành `_`), crate khác đọc `[package.metadata.autoxide] module`.
/// Lệch thì record của crate trỏ được vào bảng của module khác mà bước đối chiếu lúc khởi động không thấy với record
/// không khai trong `Manifest::records`.
fn metadata_name(dir: &Path, crate_name: &str, module: &str) -> Result<Vec<Violation>, String> {
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml"))
        .map_err(|error| format!("cannot read {}: {error}", dir.join("Cargo.toml").display()))?;
    let (effective, line, source) = match crate_name.strip_prefix("autoxide-") {
        Some(name) => (Some(name.replace('-', "_")), 1, format!("the crate name `{crate_name}`")),
        None => match metadata_module(&manifest) {
            Some((name, line)) => {
                let source = format!("`[package.metadata.autoxide] module = \"{name}\"`");
                (Some(name), line, source)
            }
            None => (None, 1, String::new()),
        },
    };
    Ok(match effective {
        Some(name) if name != module => vec![Violation {
            rule: "module-name",
            location: format!("modules/{module}/Cargo.toml:{line}"),
            message: format!(
                "records take their table prefix `{name}_` from {source}, which differs from \
                 `Manifest::new(\"{module}\")`: it must be the module's own name"
            ),
        }],
        _ => Vec::new(),
    })
}

/// `module = "…"` dưới `[package.metadata.autoxide]` và số dòng của nó (như macro `Record` đọc).
fn metadata_module(manifest: &str) -> Option<(String, usize)> {
    let mut in_section = false;
    for (index, line) in manifest.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            in_section = line == "[package.metadata.autoxide]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_section) else { continue };
        if key.trim() == "module" {
            return Some((value.trim().trim_matches('"').to_owned(), index + 1));
        }
    }
    None
}

/// Package của crate ở `dir` và gốc workspace chứa nó.
fn this_package(dir: &Path) -> Result<(Package, PathBuf), String> {
    let workspace = crate::workspace::load_at(&dir.join("Cargo.toml"))?;
    let root = workspace.root.clone();
    let package = workspace
        .packages
        .into_iter()
        .find(|package| root.join(&package.dir).canonicalize().is_ok_and(|found| found == dir))
        .ok_or_else(|| format!("`cargo metadata` does not list the crate at {}", dir.display()))?;
    Ok((package, root))
}

/// Luật `compile-alone`: module build được MỘT MÌNH (`cargo check --lib -p <crate>`, không kéo
/// `[dev-dependencies]`), nên kernel chỉ có feature của chính module. Trong workspace, cargo gộp feature của mọi crate
/// đang build (test kit bật `testing`, server kéo `host`): mục kernel chỉ dành cho test kit hay binary biên dịch được ở
/// đó mà không biên dịch được ở đây. Trả vi phạm (không phải lỗi) khi build hỏng, kèm vài dòng lỗi đầu của cargo.
pub fn compile_alone(dir: &Path) -> Result<Vec<Violation>, String> {
    let dir =
        dir.canonicalize().map_err(|error| format!("cannot open {}: {error}", dir.display()))?;
    let (package, workspace_root) = this_package(&dir)?;
    let cargo = crate::workspace::cargo();
    let mut command = crate::workspace::cargo_plain();
    // Chạy ở gốc workspace: `.cargo/config.toml` của nó áp vào lần dựng (cờ SQLite…), nên thư viện C dùng lại được bản của
    // `check.sh`, dù lệnh được gọi từ thư mục nào.
    command
        .current_dir(&workspace_root)
        .args(["check", "--lib", "--quiet", "--message-format", "short", "-p", &package.name])
        .arg("--manifest-path")
        .arg(dir.join("Cargo.toml"));
    // Có `Cargo.lock` thì không để lệnh kiểm sửa nó. Chỉ nhìn gốc workspace của module: `Cargo.lock` của workspace
    // khác ở thư mục cha (ví dụ gốc repo Autoxide, bên ngoài `examples/external-module`) không phải lock của module.
    let locked = workspace_root.join("Cargo.lock").is_file();
    if locked {
        command.arg("--locked");
    }
    let output =
        command.output().map_err(|error| format!("cannot run `{cargo} check`: {error}"))?;
    if output.status.success() {
        return Ok(Vec::new());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Cargo từ chối sửa `Cargo.lock` vì `--locked`: lock không khớp các `Cargo.toml` (hay gặp nhất: lock chép từ repo
    // core). Code của module không sai gì — báo đúng lỗi lock, không báo "không build được một mình".
    if locked && stderr.contains("--locked") {
        return Ok(vec![Violation {
            rule: "cargo-lock",
            location: "Cargo.lock".to_owned(),
            message: format!(
                "Cargo.lock does not match the Cargo.toml files of this workspace, and the check does not change it \
                 (`cargo check --locked` refused to): {}",
                stderr.lines().find(|line| line.contains("--locked")).unwrap_or("").trim()
            ),
        }]);
    }
    let errors: Vec<&str> = stderr.lines().filter(|line| line.contains("error")).take(10).collect();
    Ok(vec![Violation {
        rule: "compile-alone",
        location: "Cargo.toml".to_owned(),
        message: format!(
            "the module does not build on its own (`cargo check --lib -p {}`, without dev-dependencies): {}",
            package.name,
            if errors.is_empty() { stderr.trim().to_owned() } else { errors.join("; ") }
        ),
    }])
}

/// Các crate module trong `dir`: chính `dir` nếu nó là crate module, không thì các thư mục con trực tiếp là crate
/// module (gốc workspace sinh bởi `cargo autoxide new`: `<module>/`, `server/`). Crate module là crate có
/// `src/lib.rs` khai tên module (`Manifest::new("…")`).
pub fn find_modules(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let is_module = |dir: &Path| {
        std::fs::read_to_string(dir.join("src/lib.rs"))
            .is_ok_and(|text| module_name(&text).is_some())
    };
    if is_module(dir) {
        return Ok(vec![dir.to_path_buf()]);
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && is_module(path))
        .collect();
    found.sort();
    if found.is_empty() {
        return Err(format!(
            "no Autoxide module found in {}: run this in the folder made by `cargo autoxide new` \
             (or give the folder of a module crate, the one whose src/lib.rs has `Manifest::new(\"…\")`)",
            dir.display()
        ));
    }
    Ok(found)
}

/// Tên module: chuỗi trả về của `fn name(&self)` trong `src/lib.rs` (cùng dòng hay dòng kế, như
/// `cargo fmt` viết).
fn module_name(lib: &str) -> Option<String> {
    // Hợp đồng mới: tên là chuỗi đầu tiên của `Manifest::new(…)`.
    let marker = if lib.contains("fn name(&self)") { "fn name(&self)" } else { "Manifest::new(" };
    let mut lines = lib.lines().skip_while(|line| !line.contains(marker));
    let found: String = lines.by_ref().take(3).collect::<Vec<_>>().join(" ");
    let name = found.split('"').nth(1)?;
    let valid = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    valid.then(|| name.to_owned())
}

/// Gốc workspace tạm: `<tạm>/modules/<tên>` là symlink tới crate. Tự xoá khi xong.
struct TempRoot(PathBuf);

impl TempRoot {
    fn new(target: &Path, module: &str) -> Result<Self, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let root = std::env::temp_dir()
            .join(format!("autoxide-check-module-{}-{nanos}", std::process::id()));
        let modules = root.join("modules");
        std::fs::create_dir_all(&modules)
            .map_err(|error| format!("cannot create {}: {error}", modules.display()))?;
        let created = TempRoot(root);
        link(target, &modules.join(module))?;
        Ok(created)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        // Xoá symlink trước (không đi theo nó), rồi tới thư mục tạm.
        if let Ok(entries) = std::fs::read_dir(self.0.join("modules")) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn link(target: &Path, link: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, link)
        .map_err(|error| format!("cannot link {}: {error}", link.display()))
}

#[cfg(not(unix))]
fn link(_target: &Path, _link: &Path) -> Result<(), String> {
    Err("`cargo autoxide check` needs symbolic links; run it on Linux, macOS or WSL".to_owned())
}

#[cfg(test)]
mod rules_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_module_doc_tu_ham_name() {
        let lib = "impl Module for X {\n    fn name(&self) -> &'static str {\n        \
                   \"bookmarks\"\n    }\n    fn description(&self) -> &'static str {\n        \
                   \"Other.\"\n    }\n}\n";
        assert_eq!(module_name(lib), Some("bookmarks".to_owned()));
        assert_eq!(module_name("fn other() {}"), None);
        assert_eq!(module_name("fn name(&self) -> &'static str { \"Not A Name\" }"), None);
        // Hợp đồng mới: tên trong `Manifest::new(…)`, cùng dòng hay dòng kế.
        assert_eq!(module_name("Manifest::new(\"hello\", \"Greets.\")"), Some("hello".to_owned()));
        assert_eq!(module_name("Manifest::new(\n    \"notes\",\n"), Some("notes".to_owned()));
    }

    fn crate_with(files: &[(&str, &str)]) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let dir = std::env::temp_dir()
            .join(format!("autoxide-external-test-{}-{nanos}", std::process::id()));
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    const MANIFEST: &str =
        "[package]\nname = \"acme-bookmarks\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";

    const LIB: &str = "pub mod api;\nmod service;\npub fn module() -> impl Module {\n    M\n}\n\
                       impl Module for M {\n    fn name(&self) -> &'static str {\n        \
                       \"bookmarks\"\n    }\n}\n";

    #[cfg(unix)]
    #[test]
    fn crate_ngoai_dung_luat_thi_khong_vi_pham() {
        let dir = crate_with(&[
            ("Cargo.toml", MANIFEST),
            ("src/lib.rs", LIB),
            ("src/api.rs", "pub trait Bookmarks {}\n"),
            (
                "src/service.rs",
                "fn f() -> Error {\n    Error::not_found(\"bookmarks.missing\", \"Missing.\")\n}\n",
            ),
            ("locales/vi.json", "{\"bookmarks.missing\": \"Không có.\"}"),
        ]);
        let (module, violations) = check(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(module, "bookmarks");
        assert_eq!(violations, Vec::new());
    }

    #[cfg(unix)]
    #[test]
    fn crate_ngoai_vi_pham_duoc_bao_theo_duong_dan_cua_no() {
        let dir = crate_with(&[
            (
                "Cargo.toml",
                &format!("{MANIFEST}[package.metadata.autoxide]\nmodule = \"kernel\"\n"),
            ),
            ("src/lib.rs", &format!("{LIB}pub mod entity;\n")),
            ("src/api.rs", "pub trait Bookmarks {}\n"),
            (
                "src/service.rs",
                "fn f() -> Error {\n    Error::not_found(\"bookmarks.missing\", \"Missing.\")\n}\n",
            ),
            ("src/entity.rs", ""),
        ]);
        let (_, violations) = check(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let found: Vec<(&str, &str)> = violations
            .iter()
            .map(|violation| (violation.rule, violation.location.as_str()))
            .collect();
        assert!(found.contains(&("module-surface", "src/lib.rs:11")), "{found:?}");
        assert!(found.contains(&("module-name", "Cargo.toml:6")), "{found:?}");
        assert!(found.iter().any(|(rule, _)| rule.starts_with("i18n")), "{found:?}");
    }

    // Macro `Record` lấy tên từ crate `autoxide-<x>` trước metadata: luật xét đúng thứ tự đó.
    #[cfg(unix)]
    #[test]
    fn ten_crate_autoxide_khac_ten_module_bi_bao() {
        let manifest =
            "[package]\nname = \"autoxide-notebooks\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
        let dir = crate_with(&[("Cargo.toml", manifest), ("src/lib.rs", LIB)]);
        let found = metadata_name(&dir, "autoxide-notebooks", "bookmarks").unwrap();
        let same = metadata_name(&dir, "autoxide-notebooks", "notebooks").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("`notebooks_`"), "{}", found[0].message);
        assert!(same.is_empty(), "{same:?}");
    }

    // `compile-alone` chạy cargo thật: crate không phụ thuộc gì nên build trong vài giây. Build được thì không vi phạm;
    // không build được (ở đây: lỗi kiểu, như khi module gọi hàm chỉ test kit có) thì một vi phạm kèm dòng lỗi của cargo.
    #[test]
    fn build_mot_minh_hong_thi_bao_compile_alone() {
        // `[workspace]` rỗng: crate tạm là gốc workspace của chính nó, không lẫn vào workspace nào ở thư mục cha.
        let manifest = format!("{MANIFEST}\n[workspace]\n");
        let good =
            crate_with(&[("Cargo.toml", &manifest), ("src/lib.rs", "pub fn f() -> u8 { 1 }\n")]);
        let bad = crate_with(&[
            ("Cargo.toml", &manifest),
            ("src/lib.rs", "pub fn f() -> u8 { \"x\" }\n"),
        ]);
        let built = compile_alone(&good).unwrap();
        let broken = compile_alone(&bad).unwrap();
        let _ = std::fs::remove_dir_all(&good);
        let _ = std::fs::remove_dir_all(&bad);
        assert!(built.is_empty(), "{built:?}");
        assert_eq!(broken.len(), 1, "{broken:?}");
        assert_eq!(broken[0].rule, "compile-alone");
        assert!(broken[0].message.contains("acme-bookmarks"), "{}", broken[0].message);
        assert!(broken[0].message.contains("error"), "{}", broken[0].message);
    }

    // Lock chép từ chỗ khác (không khớp `Cargo.toml`): báo `cargo-lock` kèm cách sửa, không báo `compile-alone`.
    #[test]
    fn lock_khong_khop_thi_bao_cargo_lock() {
        let manifest = format!("{MANIFEST}\n[workspace]\n");
        let lock = "version = 4\n\n[[package]]\nname = \"someone-else\"\nversion = \"0.1.0\"\n";
        let dir = crate_with(&[
            ("Cargo.toml", &manifest),
            ("Cargo.lock", lock),
            ("src/lib.rs", "pub fn f() -> u8 { 1 }\n"),
        ]);
        let found = compile_alone(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].rule, "cargo-lock", "{found:?}");
        assert!(crate::hints::fix("cargo-lock").unwrap().contains("cargo update --workspace"));
    }

    #[test]
    fn tim_crate_module_trong_repo_hay_chinh_no() {
        let repo = crate_with(&[
            ("bookmarks/src/lib.rs", LIB),
            ("server/src/main.rs", "fn main() {}\n"),
            ("hello/src/lib.rs", "fn m() -> Manifest { Manifest::new(\"hello\", \"Hi.\") }\n"),
        ]);
        let found = find_modules(&repo).unwrap();
        assert_eq!(found, vec![repo.join("bookmarks"), repo.join("hello")]);
        assert_eq!(find_modules(&repo.join("bookmarks")).unwrap(), vec![repo.join("bookmarks")]);
        let error = find_modules(&repo.join("server")).unwrap_err();
        let _ = std::fs::remove_dir_all(&repo);
        assert!(error.contains("no Autoxide module found"), "{error}");
    }
}
