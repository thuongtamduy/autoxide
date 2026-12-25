//! Luật ranh giới của workspace, kiểm tự động trong gate.
//!
//! Trình biên dịch đã lo phần chính: thứ không `pub` thì crate khác không dùng
//! được, và cargo cấm phụ thuộc vòng. File này kiểm những thứ trình biên dịch
//! KHÔNG biết (xem docs/DECISIONS.md):
//!
//! 1. `layout` — crate nằm đúng chỗ đã quy ước.
//! 2. `license`, `lints` — mọi crate khai license chung và dùng lint chung.
//!    `lint-allow` — không tắt các lint an toàn (`unsafe`, `unwrap`, `expect`,
//!    `panic`…) trong `src/`; chỉ file trong `tests/` và `benches/` được tắt.
//!    `env-access` — cấu hình chỉ đọc qua `autoxide_kernel::config`, không gọi
//!    `std::env::var` rải rác.
//! 3. `dependency` — chiều phụ thuộc: kernel không biết module, testkit chỉ dùng
//!    cho test, không ai phụ thuộc vào binary.
//! 4. `module-surface` — module chỉ mở ra ngoài `pub mod api` (hợp đồng) và
//!    `pub fn module` (để binary đăng ký). Nhờ vậy trình biên dịch tự chặn mọi
//!    truy cập vào phần bên trong, kể cả entity (bảng) của module.
//! 5. `module-import` — module khác chỉ được dùng `<crate>::api::…`.
//! 6. `api-self-contained` — `api` không kéo phần bên trong ra ngoài.
//! 7. `module-routes` — route của module đăng ký qua `.routes(routes!(…))` để luôn
//!    có tài liệu OpenAPI; không dùng `.route(…)` trần.
//! 8. `handler-database` — handler (`src/http…`) và tool MCP (`src/tools…`) không tự
//!    đọc hay ghi database: việc đó thuộc service (luật kiến trúc 5 và 8 của CLAUDE.md).
//! 9. `entity-tenant` — entity là bảng cấp khách hàng, có `tenant_id` (ở `tenancy.rs`).
//! 10. `raw-statement` — câu SQL viết tay dựng bằng `autoxide_kernel::database::statement` (ở
//!     `raw_statement.rs`): nó thêm kiểu cho giá trị thời gian mà Postgres cần.
//! 11. `tenant-context` — code module ngoài test không dựng hay sửa `TenantContext` (`new`, `default_on`,
//!     `with_read_only`…) hay dựng `JobContext` (`for_database`, `for_tenant`; ở `tenant_context.rs`): module dùng
//!     ngữ cảnh kernel trao.
//!
//! Luật 4–6 đọc mã nguồn theo dòng, dựa vào việc `cargo fmt` đã chuẩn hoá định
//! dạng (gate chạy fmt trước). Đây là lưới chặn lỗi vô ý, không phải bộ phân
//! tích cú pháp đầy đủ.

use std::fmt;
use std::fs;
use std::path::Path;

use crate::workspace::{DepKind, Package, Role, Workspace};

pub use external_deps::check_external_dependencies;

mod external_deps;
mod raw_statement;
mod tenant_context;
mod test_layout;

/// License mọi crate phải khai.
pub const LICENSE: &str = "MIT OR Apache-2.0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// Tên luật, ổn định để tra trong file này.
    pub rule: &'static str,
    /// Crate hoặc `file:dòng`.
    pub location: String,
    pub message: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}: {}", self.rule, self.location, self.message)?;
        // Một dòng "cách sửa" dưới vi phạm (`hints.rs`).
        match crate::hints::fix(self.rule) {
            Some(fix) => write!(f, "\n    how to fix: {fix}"),
            None => Ok(()),
        }
    }
}

/// Kiểm toàn bộ workspace trên đĩa. `Err` là lỗi đọc file, không phải vi phạm.
pub fn check_workspace(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();

    for package in &workspace.packages {
        let manifest_path = workspace.root.join(&package.dir).join("Cargo.toml");
        let manifest = read(&manifest_path)?;
        violations.extend(check_manifest(package, &manifest));
    }

    violations.extend(check_dependencies(workspace));

    for package in &workspace.packages {
        violations.extend(test_layout::check(&workspace.root, package));
        violations.extend(raw_statement::check(&workspace.root, package)?);
    }

    for package in &workspace.packages {
        let crate_dir = workspace.root.join(&package.dir);
        for file in rust_files(&crate_dir.join("src"))? {
            let text = read(&crate_dir.join(&file))?;
            violations.extend(check_lint_allows(package, &file, &text));
            violations.extend(check_env_access(package, &file, &text));
        }
    }

    let modules: Vec<&Package> =
        workspace.packages.iter().filter(|package| package.role == Role::Module).collect();
    for module in &modules {
        let other_idents: Vec<String> = modules
            .iter()
            .filter(|other| other.name != module.name)
            .map(|other| other.ident())
            .collect();
        let crate_dir = workspace.root.join(&module.dir);
        for file in rust_files(&crate_dir.join("src"))? {
            let text = read(&crate_dir.join(&file))?;
            violations.extend(check_module_source(module, &file, &text, &other_idents));
            violations.extend(tenant_context::check_source(module, &file, &text));
        }
    }

    Ok(violations)
}

/// Các luật của file này áp cho MỘT module nằm ngoài repo (`cargo autoxide check`, xem
/// `external.rs`): `workspace` chỉ có module đó. Không kiểm `layout`, `license`, `lints`,
/// `dependency`, `test-binary` — quy ước của workspace này — và `module-import` (không biết các
/// module khác; trình biên dịch vẫn chặn phần riêng tư của chúng).
pub fn check_external_module(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for package in &workspace.packages {
        let crate_dir = workspace.root.join(&package.dir);
        violations.extend(raw_statement::check(&workspace.root, package)?);
        for file in rust_files(&crate_dir.join("src"))? {
            let text = read(&crate_dir.join(&file))?;
            violations.extend(check_lint_allows(package, &file, &text));
            violations.extend(check_env_access(package, &file, &text));
            violations.extend(check_module_source(package, &file, &text, &[]));
            violations.extend(tenant_context::check_source(package, &file, &text));
        }
    }
    Ok(violations)
}

/// Luật `layout`, `license`, `lints` cho một crate. `manifest` là nội dung
/// `Cargo.toml` của nó.
pub fn check_manifest(package: &Package, manifest: &str) -> Vec<Violation> {
    let mut violations = Vec::new();
    let location = format!("{}/Cargo.toml", package.dir);

    if package.role == Role::Unknown {
        violations.push(Violation {
            rule: "layout",
            location: location.clone(),
            message:
                "crate must live in crates/kernel, crates/macros, crates/host, crates/testkit, crates/app, \
                      crates/cli, modules/<name> or xtask"
                    .to_owned(),
        });
    }
    if package.license.as_deref() != Some(LICENSE) {
        violations.push(Violation {
            rule: "license",
            location: location.clone(),
            message: format!("add `license.workspace = true` (must be \"{LICENSE}\")"),
        });
    }
    if !inherits_workspace_lints(manifest) {
        violations.push(Violation {
            rule: "lints",
            location,
            message: "add a `[lints]` section with `workspace = true`".to_owned(),
        });
    }
    violations
}

/// Manifest có `[lints] workspace = true` (hoặc dạng viết tắt `lints.workspace = true`).
fn inherits_workspace_lints(manifest: &str) -> bool {
    let mut section = "";
    for line in manifest.lines() {
        // Bỏ chú thích cuối dòng và khoảng trắng để so sánh không phụ thuộc cách viết.
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        let found = match section {
            "[lints]" => compact == "workspace=true",
            "" => compact == "lints.workspace=true",
            _ => false,
        };
        if found {
            return true;
        }
    }
    false
}

/// Các lint thực thi "Luật code" của CLAUDE.md; khớp với `[workspace.lints]`
/// trong `Cargo.toml` gốc.
const PROTECTED_LINTS: [&str; 7] = [
    "unsafe_code",
    "clippy::unwrap_used",
    "clippy::expect_used",
    "clippy::panic",
    "clippy::todo",
    "clippy::unimplemented",
    "clippy::dbg_macro",
];

/// Luật `lint-allow` cho một file trong `src/`: không được nới các lint an toàn
/// bằng `#[allow(...)]` hay `#[expect(...)]`. Cần `unwrap` trong test thì viết
/// test trong `#[cfg(test)] mod tests` (clippy tự miễn) hoặc trong `tests/`.
pub fn check_lint_allows(package: &Package, file: &str, text: &str) -> Vec<Violation> {
    let mut violations = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim_start();
        // Thuộc tính có dạng `#[allow(...)]`, `#![allow(...)]`, `#[cfg_attr(x, allow(...))]`.
        let is_attribute = line.starts_with("#[") || line.starts_with("#![");
        let relaxes = line.contains("allow(") || line.contains("expect(");
        if !(is_attribute && relaxes) {
            continue;
        }
        for lint in PROTECTED_LINTS {
            if contains_lint(line, lint) {
                violations.push(Violation {
                    rule: "lint-allow",
                    location: format!("{}/{}:{}", package.dir, file, index + 1),
                    message: format!(
                        "`{lint}` must not be relaxed in src/; return an error instead, \
                         or move test-only code into `#[cfg(test)]` or tests/"
                    ),
                });
            }
        }
    }
    violations
}

/// `line` có nhắc đúng lint `lint` không (không tính tên dài hơn chứa nó, vd
/// `clippy::panic_in_result_fn` không phải `clippy::panic`).
fn contains_lint(line: &str, lint: &str) -> bool {
    let is_ident_char = |c: char| c.is_alphanumeric() || c == '_' || c == ':';
    line.match_indices(lint).any(|(position, _)| {
        let before = line[..position].chars().next_back();
        let after = line[position + lint.len()..].chars().next();
        !before.is_some_and(is_ident_char) && !after.is_some_and(is_ident_char)
    })
}

/// File duy nhất của kernel được đọc biến môi trường của tiến trình.
const ENV_ACCESS_FILE: &str = "src/config/source.rs";

/// Luật `env-access`: kernel, binary và module đọc cấu hình qua `ConfigSource` /
/// `ConfigReader` của kernel — để mọi biến đều được khai bằng `Setting`,
/// được kiểm lúc khởi động và có mặt trong `.env.example`. Testkit và xtask là
/// công cụ, không thuộc luật này.
pub fn check_env_access(package: &Package, file: &str, text: &str) -> Vec<Violation> {
    let governed = matches!(package.role, Role::Kernel | Role::App | Role::Host | Role::Module);
    if !governed || (package.role == Role::Kernel && file == ENV_ACCESS_FILE) {
        return Vec::new();
    }
    let mut violations = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let reads_environment = ["env::var(", "env::var_os(", "env::vars(", "env::vars_os("]
            .iter()
            .any(|call| line.contains(call));
        if reads_environment {
            violations.push(Violation {
                rule: "env-access",
                location: format!("{}/{}:{}", package.dir, file, index + 1),
                message: "read configuration through `autoxide_kernel::config` (declare a \
                          `Setting`), not from the process environment directly"
                    .to_owned(),
            });
        }
    }
    violations
}

/// Luật `dependency`: chiều phụ thuộc giữa các crate nội bộ.
pub fn check_dependencies(workspace: &Workspace) -> Vec<Violation> {
    let mut violations = Vec::new();
    for package in &workspace.packages {
        for dep in &package.deps {
            // Chỉ xét dependency là crate của workspace; thư viện ngoài do cargo-deny lo.
            let Some(target) = workspace.package(&dep.name) else { continue };
            // Module được khai testkit ở `[dependencies]` nếu `optional` và chỉ feature `bench-seed` bật nó: phần dùng
            // chung của lệnh sinh dữ liệu đo nằm ở testkit.
            let optional_testkit = package.role == Role::Module
                && target.role == Role::Testkit
                && dep.kind == DepKind::Normal
                && dep.optional
                && fs::read_to_string(workspace.root.join(&package.dir).join("Cargo.toml"))
                    .is_ok_and(|manifest| only_bench_seed_enables(&manifest, &target.name));
            if optional_testkit {
                continue;
            }
            if let Some(reason) = forbidden_dependency(package.role, target.role, dep.kind) {
                violations.push(Violation {
                    rule: "dependency",
                    location: format!("{}/Cargo.toml", package.dir),
                    message: format!("must not depend on `{}`: {reason}", target.name),
                });
            }
        }
    }
    violations
}

/// Trong `[features]` của `manifest`, chỉ feature `bench-seed` nhắc `dependency` (`"dep:<tên>"`, `"<tên>/…"`,
/// `"<tên>?/…"`), và
/// nó có nhắc.
fn only_bench_seed_enables(manifest: &str, dependency: &str) -> bool {
    let mut section = "";
    let mut current = "";
    let mut bench_seed = false;
    for line in manifest.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        if section != "[features]" || line.is_empty() {
            continue;
        }
        // Feature viết nhiều dòng: dòng có `=` mở feature mới, các dòng sau thuộc feature đó.
        if let Some((name, _)) = line.split_once('=') {
            current = name.trim();
        }
        let mentions = line.contains(&format!("\"dep:{dependency}\""))
            || line.contains(&format!("\"{dependency}/"))
            || line.contains(&format!("\"{dependency}?/"))
            || line.contains(&format!("\"{dependency}\""));
        if mentions {
            if current != "bench-seed" {
                return false;
            }
            bench_seed = true;
        }
    }
    bench_seed
}

/// Trả lý do nếu crate vai `from` không được phụ thuộc crate vai `to`.
pub(super) fn forbidden_dependency(from: Role, to: Role, kind: DepKind) -> Option<&'static str> {
    match (from, to) {
        // Vị trí lạ đã bị luật `layout` báo; không báo chồng.
        (Role::Unknown, _) | (_, Role::Unknown) => None,
        (_, Role::App) => Some("the binary is the top of the graph; nothing depends on it"),
        // xtask chạy chung luật với `cargo autoxide`; ngoài nó, không ai dùng thư viện của CLI.
        (Role::Tool, Role::Cli) => None,
        (_, Role::Cli) => {
            Some("crates/cli is the `cargo autoxide` tool; only xtask uses its library")
        }
        (Role::Cli, _) => Some(
            "crates/cli must not depend on the core: it installs in seconds and works without the core's source",
        ),
        (_, Role::Tool) => Some("xtask is developer tooling, not a library"),
        (Role::Tool, _) => Some("xtask must stay independent of the code it checks"),
        (_, Role::Testkit) if kind != DepKind::Dev => Some(
            "testkit is test-only; declare it under [dev-dependencies] (a module may add it as an optional \
                 dependency behind a benchmark feature such as `bench-seed`)",
        ),
        (Role::Kernel | Role::Testkit | Role::Host, Role::Module) => {
            Some("kernel, testkit and host must not know any module (dependencies point inward)")
        }
        (from, Role::Host) if from != Role::App => Some(
            "autoxide-host is internal to the binary, not a contract; log with `tracing`, record with \
             `metrics`, and take everything else from `autoxide_kernel`",
        ),
        (Role::Features, _) => Some("it only turns on features of third-party libraries"),
        (from, Role::Features) if from != Role::Kernel => {
            Some("it comes with `autoxide-kernel`; it has no code to use")
        }
        (Role::Macros, _) => Some("the macro crate depends on no workspace crate"),
        (from, Role::Macros) if from != Role::Kernel => Some(
            "use the macros through `autoxide_kernel` (`autoxide_kernel::db::Record`), not this crate",
        ),
        _ => None,
    }
}

/// Luật 4–6 cho một file `.rs` của module. `file` là đường dẫn tương đối so với
/// thư mục crate (vd `src/lib.rs`); `other_module_idents` là tên crate (dạng
/// `autoxide_xxx`) của các module KHÁC.
pub fn check_module_source(
    module: &Package,
    file: &str,
    text: &str,
    other_module_idents: &[String],
) -> Vec<Violation> {
    let mut violations = Vec::new();
    let is_lib = file == "src/lib.rs";
    let is_api = file == "src/api.rs" || file.starts_with("src/api/");
    let is_entry_point = !file.ends_with("/tests.rs")
        && !file.contains("/tests/")
        && (file == "src/http.rs"
            || file.starts_with("src/http/")
            || file == "src/tools.rs"
            || file.starts_with("src/tools/"));
    // Test nằm cuối file trong `#[cfg(test)] mod tests`: từ đó trở xuống không phải handler.
    let mut in_tests = false;

    for (index, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        in_tests = in_tests || line.trim() == "#[cfg(test)]";
        let location = format!("{}/{}:{}", module.dir, file, index + 1);
        let mut report = |rule: &'static str, message: String| {
            violations.push(Violation { rule, location: location.clone(), message });
        };

        if is_lib && is_forbidden_public_item(line) {
            report(
                "module-surface",
                "a module crate may only expose `pub mod api;` and `pub fn module(...)`; \
                 make this `pub(crate)` or move it into `api`"
                    .to_owned(),
            );
        }
        if line.contains("#[macro_export]") {
            report(
                "module-surface",
                "`#[macro_export]` exposes a macro at the crate root; modules must not export macros"
                    .to_owned(),
            );
        }
        for ident in other_module_idents {
            if uses_path_outside(line, ident, "api") {
                report(
                    "module-import",
                    format!("use another module only through its contract: `{ident}::api::...`"),
                );
            }
        }
        if let Some(call) = UNDOCUMENTED_ROUTE_CALLS.iter().find(|call| line.contains(*call)) {
            report(
                "module-routes",
                format!(
                    "`{}…)` adds a route without OpenAPI documentation; register handlers with \
                     `.routes(routes!(handler))`",
                    call.trim_start_matches('.')
                ),
            );
        }
        if is_entry_point && !in_tests && touches_database(line) {
            report(
                "handler-database",
                "handlers and MCP tools only call the service layer; move this database access \
                 into a service method"
                    .to_owned(),
            );
        }
        if is_api && uses_path_outside(line, "crate", "api") {
            report(
                "api-self-contained",
                "`api` is the published contract and must not reference crate internals; \
                 define the type in `api` and let internals depend on it"
                    .to_owned(),
            );
        }
    }
    violations
}

/// Dòng mở kết nối database để đọc hay ghi (`service.database.read()`, `begin_write()`…).
fn touches_database(line: &str) -> bool {
    line.contains("database")
        && [".read()", ".write()", "begin_write("].iter().any(|call| line.contains(call))
}

/// Các lời gọi thêm route mà KHÔNG kèm tài liệu OpenAPI. (`.routes(` — có `s` — là
/// cách đúng và không khớp các chuỗi này.)
const UNDOCUMENTED_ROUTE_CALLS: [&str; 4] =
    [".route(", ".route_service(", ".nest_service(", ".fallback("];

/// Một dòng ở cấp cao nhất của `lib.rs` (cột 0, sau khi fmt) mở thứ gì đó ra
/// ngoài mà không phải hai thứ được phép.
fn is_forbidden_public_item(line: &str) -> bool {
    // `pub(crate)` không khớp `"pub "` nên không bị tính.
    line.starts_with("pub ") && line != "pub mod api;" && !line.starts_with("pub fn module(")
}

/// `line` có dùng định danh `root` mà KHÔNG đi tiếp vào `root::<allowed>` không?
///
/// Ví dụ với `root = "autoxide_auth"`, `allowed = "api"`:
/// `autoxide_auth::api::Users` hợp lệ; `autoxide_auth::service::x`,
/// `autoxide_auth::{api, module}` và `use autoxide_auth as a` đều vi phạm.
fn uses_path_outside(line: &str, root: &str, allowed: &str) -> bool {
    let is_ident_char = |c: char| c.is_alphanumeric() || c == '_';
    let mut rest = line;
    let mut previous: Option<char> = None;

    while let Some(position) = rest.find(root) {
        let before = rest[..position].chars().next_back().or(previous);
        let after = &rest[position + root.len()..];
        // Chỉ tính khi `root` đứng riêng thành một định danh, không phải một
        // phần của tên dài hơn (vd `autoxide_auth_extra`, `my_crate`).
        let standalone =
            !before.is_some_and(is_ident_char) && !after.chars().next().is_some_and(is_ident_char);
        if standalone {
            let inside_allowed = after
                .strip_prefix("::")
                .and_then(|path| path.strip_prefix(allowed))
                .is_some_and(|tail| !tail.chars().next().is_some_and(is_ident_char));
            if !inside_allowed {
                return true;
            }
        }
        previous = root.chars().next_back();
        rest = after;
    }
    false
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

/// Mọi file `.rs` dưới `src_dir`, trả về dạng `src/...` dùng `/`, đã sắp xếp.
pub fn rust_files(src_dir: &Path) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    collect_rust_files(src_dir, "src", &mut files)?;
    files.sort();
    Ok(files)
}

fn collect_rust_files(dir: &Path, prefix: &str, files: &mut Vec<String>) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|error| format!("cannot list {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot list {}: {error}", dir.display()))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = format!("{prefix}/{name}");
        if path.is_dir() {
            collect_rust_files(&path, &relative, files)?;
        } else if name.ends_with(".rs") {
            files.push(relative);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
