//! Luật của lớp kernel thay thư viện:
//!
//! - `wrapped-libraries`: module không khai thư viện đã có lớp của kernel (danh sách ở [`LIBRARIES`]). Module chưa
//!   chuyển xong nằm trong [`BASELINE`], chỉ được giảm.
//! - `private-paths`: mã viết tay không gọi `autoxide_kernel::__private` — đường đó chỉ cho mã do macro của kernel
//!   sinh ra, không thuộc hợp đồng.
//! - `raw-sql`: số chỗ gọi `.sql(` (SQL viết tay của lớp `db`) trong mã không phải test của module, theo
//!   [`BASELINE`] chỉ được giảm: kiểm `:tenant` của nó chỉ là rào phụ, nên mỗi chỗ mới là một quyết định có lý do.
//!   File migration (`src/migration.rs`, `src/migration/**`) không tính: `Plan::sql` và `DataStep` (qua
//!   `db::MigrationDb`) là cách làm đã chốt của lớp migration (`docs/DECISIONS.md` mục "Migration") — migration chạy
//!   trên schema của thời nó, quét mọi khách theo thiết kế.

use std::fs;
use std::path::Path;

use crate::boundaries::{Violation, rust_files};
use crate::workspace::{DepKind, Role, Workspace};

/// Thư viện module không khai trực tiếp (đường hiển thị trong thông báo; nội dung nhúng sẵn, xem [`wrapped_libraries`]).
pub const LIBRARIES: &str = "crates/cli/wrapped-libraries.txt";
/// Chỗ cũ chờ chuyển của `wrapped-libraries` và `raw-sql` (định dạng ở `xtask/src/baseline.rs`).
pub const BASELINE: &str = "xtask/library-baseline.txt";

// Nhúng lúc biên dịch: `cargo autoxide check` (cài từ crates.io, không có mã nguồn core) dùng cùng danh sách với
// `cargo xtask check`.
const LIBRARIES_TEXT: &str = include_str!("../wrapped-libraries.txt");

/// Tên crate trong [`LIBRARIES`]: một tên mỗi dòng, `#` là chú thích.
pub fn wrapped_libraries() -> Vec<&'static str> {
    LIBRARIES_TEXT
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Vi phạm có danh sách chỗ cũ ([`BASELINE`]): `wrapped-libraries`, `raw-sql`, `raw-database`.
pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let libraries = wrapped_libraries();
    let mut violations = Vec::new();
    for package in workspace.packages.iter().filter(|package| package.role == Role::Module) {
        let manifest = format!("{}/Cargo.toml", package.dir);
        // `tower` trong test của module được phép (thiết kế §1.1): chỉ ở `[dev-dependencies]`.
        let allowed_in_dev =
            |dep: &crate::workspace::Dep| dep.kind == DepKind::Dev && dep.name == "tower";
        for dep in package
            .deps
            .iter()
            .filter(|dep| libraries.contains(&dep.name.as_str()) && !allowed_in_dev(dep))
        {
            // Phụ thuộc của test / bench tính riêng: testkit còn lộ kiểu `http` (`StatusCode`, `Method`), nên test của
            // module đã chuyển vẫn cần `axum` tới khi testkit bọc chúng; baseline riêng, cũng chỉ giảm.
            let (rule, section) = match dep.kind {
                DepKind::Dev => ("wrapped-libraries-dev", "[dev-dependencies]"),
                DepKind::Build => ("wrapped-libraries", "[build-dependencies]"),
                DepKind::Normal => ("wrapped-libraries", "[dependencies]"),
            };
            violations.push(Violation {
                rule,
                location: manifest.clone(),
                message: format!(
                    "module depends on `{}` ({section}), which the kernel wraps: use the kernel layer instead \
                     (`autoxide_kernel::db` for queries, `autoxide_kernel::http` for endpoints; see \
                     docs/MODULE_GUIDE.md) and remove the dependency",
                    dep.name
                ),
            });
        }
        for (file, text) in module_files(workspace, package)? {
            violations.extend(hand_written(&package.dir, &file, &text, false));
        }
    }
    Ok(violations)
}

/// `raw-sql` và `raw-database` của một file (bỏ file test). `exempt_with_reason`: dòng `.sql(` có chú thích
/// `// raw-sql: <lý do>` (cùng dòng hay khối comment liền trên) thì không báo — chỗ của module ngoài repo, nơi không có
/// danh sách chỗ cũ ([`BASELINE`]) và `docs/DECISIONS.md` của core để ghi lý do. Repo core đi theo baseline nên không
/// dùng chú thích này.
fn hand_written(
    package_dir: &str,
    file: &str,
    text: &str,
    exempt_with_reason: bool,
) -> Vec<Violation> {
    let mut violations = Vec::new();
    if is_test_file(file) {
        return violations;
    }
    let source = exempt_with_reason.then(|| crate::source::Source::new(text));
    let migration = is_migration_file(file);
    for (index, line) in code_lines(text) {
        let location = format!("{package_dir}/{file}:{}", index + 1);
        let reasoned =
            source.as_ref().is_some_and(|source| source.has_marker(index + 1, RAW_SQL_MARKER));
        if !migration && !reasoned && line.contains(".sql(") {
            violations.push(Violation {
                rule: "raw-sql",
                location: location.clone(),
                message: if exempt_with_reason {
                    "hand-written SQL: express it with the `db` query builder; if it is measured to be \
                     slow, write `// raw-sql: <reason>` on this line or right above it and add a \
                     tenant-isolation test"
                } else {
                    "hand-written SQL: express it with the `db` query builder; if it is measured to be \
                     slow, record the reason (skill `record-decision`) and add a tenant-isolation test"
                }
                .to_owned(),
            });
        }
        for _ in 0..line.matches(".database()").count() {
            violations.push(Violation {
                rule: "raw-database",
                location: location.clone(),
                message: "the raw database (`TenantContext::database()`) skips the tenant filter: query \
                          through `tenant.db()` (control-plane tables: `context.kernel::<ControlPlane>()`)"
                    .to_owned(),
            });
        }
    }
    violations
}

/// Chú thích miễn trừ `raw-sql` của module ngoài repo: `// raw-sql: <lý do đã đo>`.
pub const RAW_SQL_MARKER: &str = "raw-sql:";

/// Luật không có danh sách chỗ cũ, cho module đã chuyển và cho mọi crate:
///
/// - `record-registered`: mọi `#[derive(Record)]` trong mã không phải test của module có mặt trong
///   `Manifest::records()` (`RecordInfo::of::<Tên>()`), để bước đối chiếu lúc khởi động thấy nó. Trừ record riêng tư
///   (không `pub…`) trong file migration: nó theo schema của thời migration (cho `MigrationDb::find` / `update_by_key`),
///   không được đối chiếu với schema hiện tại.
/// - `wrapped-paths`: module đã bỏ hết thư viện bọc (không còn dòng `wrapped-libraries`) không gọi `sea_orm` / `sea_query`
///   hay hàm thô của chúng ở đâu cả, kể cả migration (viết bằng `Plan` / `DataStep`) — SeaORM không thành lối đi vòng
///   quanh handle của `db`.
/// - `testing-feature`: chỉ `crates/testkit` bật feature `testing` của kernel.
pub fn check_strict(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let libraries = wrapped_libraries();
    let mut violations = Vec::new();
    // Manifest gốc (`[workspace.dependencies]`) và manifest của mọi crate trừ testkit.
    let mut manifests = vec!["Cargo.toml".to_owned()];
    manifests.extend(
        workspace
            .packages
            .iter()
            .filter(|package| package.role != Role::Testkit)
            .map(|package| format!("{}/Cargo.toml", package.dir)),
    );
    for manifest in manifests {
        let text = fs::read_to_string(workspace.root.join(&manifest))
            .map_err(|error| format!("{manifest}: {error}"))?;
        for line in kernel_testing_lines(&text) {
            violations.push(Violation {
                rule: "testing-feature",
                location: format!("{manifest}:{line}"),
                message: "only crates/testkit turns on the kernel feature `testing` (direct table access for \
                          tests); depend on `autoxide-testkit` under [dev-dependencies] instead"
                    .to_owned(),
            });
        }
    }
    for package in workspace.packages.iter().filter(|package| package.role == Role::Module) {
        violations.extend(check_module_paths(workspace, package, &libraries)?);
    }
    Ok(violations)
}

/// `wrapped-paths` và `record-registered` của MỘT module (xem [`check_strict`]); `libraries` là [`wrapped_libraries`].
fn check_module_paths(
    workspace: &Workspace,
    package: &crate::workspace::Package,
    libraries: &[&str],
) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    let converted = !package
        .deps
        .iter()
        .any(|dep| dep.kind != DepKind::Dev && libraries.contains(&dep.name.as_str()));
    let files = module_files(workspace, package)?;
    if converted {
        for (file, text) in &files {
            for (index, word) in banned_words(text) {
                violations.push(Violation {
                    rule: "wrapped-paths",
                    location: format!("{}/{file}:{}", package.dir, index + 1),
                    message: format!(
                        "`{word}` reaches the database library past the `db` layer (no tenant filter): query \
                         through `autoxide_kernel::db`; a migration records its steps in a `Plan` (data steps \
                         as `DataStep`)"
                    ),
                });
            }
        }
    }
    let mut derived = Vec::new();
    let mut registered = Vec::new();
    for (file, text) in files.iter().filter(|(file, _)| !is_test_file(file)) {
        let syntax =
            syn::parse_file(text).map_err(|error| format!("{}/{file}: {error}", package.dir))?;
        collect_records(
            &syntax.items,
            &module_path(file),
            file,
            is_migration_file(file),
            &mut derived,
        );
        registered.extend(registered_paths(&quote::ToTokens::to_token_stream(&syntax).to_string()));
    }
    for (path, file) in &derived {
        if !is_registered(path, &registered, &derived) {
            let name = path.join("::");
            violations.push(Violation {
                rule: "record-registered",
                location: format!("{}/{file}", package.dir),
                message: format!(
                    "record `{name}` is not declared in `Manifest::records()`: add \
                     `RecordInfo::of::<{name}>()` so the startup check compares it with the table"
                ),
            });
        }
    }

    Ok(violations)
}

/// Luật của module ngoài repo (`cargo autoxide check`): `wrapped-paths` và `record-registered` (như
/// [`check_strict`], chỉ phần của module), `raw-database` (kernel cấm `TenantContext::database()` vì bỏ qua lọc khách)
/// và `raw-sql` — repo core ghi chỗ SQL viết tay đã đo là chậm vào [`BASELINE`] và `docs/DECISIONS.md`, module ngoài
/// repo ghi lý do ngay tại chỗ bằng `// raw-sql: <lý do>` ([`RAW_SQL_MARKER`]). Phụ thuộc thư viện bị bọc do
/// `boundaries::check_external_dependencies` báo.
pub fn check_external(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let libraries = wrapped_libraries();
    let mut violations = Vec::new();
    for package in workspace.packages.iter().filter(|package| package.role == Role::Module) {
        violations.extend(check_module_paths(workspace, package, &libraries)?);
        for (file, text) in module_files(workspace, package)? {
            violations.extend(hand_written(&package.dir, &file, &text, true));
        }
    }
    Ok(violations)
}

/// Từ cấm trong mã của module đã chuyển: đường tới thư viện database và các hàm thô của nó.
const BANNED_WORDS: &[&str] = &[
    "sea_orm",
    "sea_query",
    "ConnectionTrait",
    "execute_unprepared",
    "execute_raw",
    "query_all_raw",
    "query_one_raw",
];

/// (số dòng, từ) của mọi từ cấm, so theo cả từ (không khớp một phần của tên khác), bỏ dòng chú thích.
fn banned_words(text: &str) -> Vec<(usize, &'static str)> {
    let mut found = Vec::new();
    for (index, line) in code_lines(text) {
        for word in line.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if let Some(banned) = BANNED_WORDS.iter().find(|banned| **banned == word) {
                found.push((index, *banned));
            }
        }
    }
    found
}

/// Đường dẫn module của file: `src/lib.rs` → `[]`, `src/entity.rs` → `[entity]`, `src/a/mod.rs` → `[a]`.
fn module_path(file: &str) -> Vec<String> {
    let inner = file.trim_start_matches("src/").trim_end_matches(".rs");
    let mut parts: Vec<String> = inner.split('/').map(str::to_owned).collect();
    if matches!(parts.last().map(String::as_str), Some("lib" | "main" | "mod")) {
        parts.pop();
    }
    parts
}

/// Mọi struct có `derive(Record)` (kể cả trong `cfg_attr`, viết nhiều dòng, mọi mức `pub`), với đường dẫn đầy đủ.
/// `migration`: file migration — bỏ qua record riêng tư (không `pub…`): Rust giữ nó trong file đó, nên nó chỉ là record
/// theo schema của thời migration; record `pub` / `pub(crate)` thì mã ngoài dùng được, vẫn phải khai.
fn collect_records(
    items: &[syn::Item],
    path: &[String],
    file: &str,
    migration: bool,
    out: &mut Vec<(Vec<String>, String)>,
) {
    for item in items {
        match item {
            syn::Item::Struct(item)
                if migration && matches!(item.vis, syn::Visibility::Inherited) => {}
            syn::Item::Struct(item) if derives_record(&item.attrs) => {
                let mut full = path.to_vec();
                full.push(item.ident.to_string());
                out.push((full, file.to_owned()));
            }
            syn::Item::Mod(module) => {
                if let Some((_, inner)) = &module.content {
                    let mut inner_path = path.to_vec();
                    inner_path.push(module.ident.to_string());
                    collect_records(inner, &inner_path, file, migration, out);
                }
            }
            _ => {}
        }
    }
}

/// `#[derive(… Record …)]` hay `#[cfg_attr(…, derive(… Record …))]`, đường dẫn đầy đủ hay ngắn.
fn derives_record(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        let name = attr.path().segments.last().map(|segment| segment.ident.to_string());
        if !matches!(name.as_deref(), Some("derive" | "cfg_attr")) {
            return false;
        }
        let tokens = quote::ToTokens::to_token_stream(attr).to_string();
        (name.as_deref() == Some("derive") || tokens.contains("derive"))
            && tokens.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == "Record")
    })
}

/// Đường dẫn trong `RecordInfo::of::<…>()` của chuỗi token, bỏ `crate` / `self` / `super` ở đầu.
fn registered_paths(tokens: &str) -> Vec<Vec<String>> {
    // Cách in token có lúc liền (`::<`), có lúc cách (`:: <`): bỏ mọi khoảng trắng trước khi tìm.
    let compact: String = tokens.chars().filter(|c| !c.is_whitespace()).collect();
    compact
        .split("RecordInfo::of::<")
        .skip(1)
        .map(|part| {
            part.split('>')
                .next()
                .unwrap_or_default()
                .split("::")
                .map(|segment| segment.trim().to_owned())
                .filter(|segment| {
                    !segment.is_empty() && !matches!(segment.as_str(), "crate" | "self" | "super")
                })
                .collect()
        })
        .collect()
}

/// Record `path` đã đăng ký: một đường dẫn đăng ký là đuôi của nó (so từng đoạn). Đường dẫn một đoạn (`Note`, qua
/// `use`) chỉ được tính khi không có record khác cùng tên.
fn is_registered(
    path: &[String],
    registered: &[Vec<String>],
    derived: &[(Vec<String>, String)],
) -> bool {
    registered.iter().any(|candidate| {
        if candidate.is_empty() || candidate.len() > path.len() || !path.ends_with(candidate) {
            return false;
        }
        candidate.len() > 1
            || derived.iter().filter(|(other, _)| other.last() == path.last()).count() == 1
    })
}

/// Số dòng (từ 1) bật feature `testing` của `autoxide-kernel`: bảng `[…dependencies.autoxide-kernel]` có `features`
/// chứa `"testing"`, hay bảng nội dòng `autoxide-kernel = { … "testing" … }` (kể cả kéo sang nhiều dòng).
fn kernel_testing_lines(manifest: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut in_kernel_table = false;
    let mut inline: Option<(usize, String)> = None;
    for (index, raw) in manifest.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or_default().trim();
        if let Some((start, buffer)) = inline.as_mut() {
            buffer.push_str(line);
            if line.contains('}') {
                if buffer.contains("\"testing\"") {
                    found.push(*start + 1);
                }
                inline = None;
            }
            continue;
        }
        if line.starts_with('[') {
            in_kernel_table = line
                .trim_matches(|c| c == '[' || c == ']')
                .ends_with("dependencies.autoxide-kernel");
            continue;
        }
        if in_kernel_table {
            if line.starts_with("features") && line.contains("\"testing\"") {
                found.push(index + 1);
            }
            continue;
        }
        if line.starts_with("autoxide-kernel") && line.contains('{') {
            if line.contains('}') {
                if line.contains("\"testing\"") {
                    found.push(index + 1);
                }
            } else {
                inline = Some((index, line.to_owned()));
            }
        }
    }
    found
}

/// Các file `.rs` dưới `src/` của crate, kèm nội dung.
fn module_files(
    workspace: &Workspace,
    package: &crate::workspace::Package,
) -> Result<Vec<(String, String)>, String> {
    let src = workspace.root.join(&package.dir).join("src");
    let mut files = Vec::new();
    for file in rust_files(&src)? {
        let text = fs::read_to_string(workspace.root.join(&package.dir).join(&file))
            .map_err(|error| format!("{file}: {error}"))?;
        files.push((file, text));
    }
    Ok(files)
}

/// Dòng mã (bỏ dòng chú thích `//`), kèm số thứ tự.
fn code_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines().enumerate().filter(|(_, line)| !line.trim_start().starts_with("//"))
}

/// `private-paths`: `__private`, các hàm dựng ẩn của lớp HTTP (`__add`, `__new`, `__describe`, `__filters`) và `impl
/// Endpoint for` viết tay, trong mã của mọi crate trừ kernel (nơi khai chúng) và crate macro (nơi sinh mã gọi chúng);
/// `cargo autoxide check` áp cho module ngoài repo. Không có danh sách chỗ cũ.
pub fn check_private_paths(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for package in &workspace.packages {
        if matches!(package.role, Role::Kernel | Role::Macros | Role::Tool | Role::Cli) {
            continue;
        }
        let dir = workspace.root.join(&package.dir);
        for sub in ["src", "tests", "benches"] {
            let base = dir.join(sub);
            if !base.is_dir() {
                continue;
            }
            for file in rust_files(&base)? {
                // `rust_files` trả đường dẫn dạng `src/…` dù thư mục gốc là gì.
                let path = base.join(file.trim_start_matches("src/"));
                let text = fs::read_to_string(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                for (index, message) in private_uses(&text) {
                    violations.push(Violation {
                        rule: "private-paths",
                        location: format!(
                            "{}/{sub}/{}:{}",
                            package.dir,
                            file.trim_start_matches("src/"),
                            index + 1
                        ),
                        message,
                    });
                }
            }
        }
    }
    Ok(violations)
}

/// Hàm ẩn mà chỉ mã do macro của kernel sinh được gọi: viết tay thì dựng được route bỏ qua `#[endpoint]` (không khai ai
/// được gọi, không có trong tài liệu mà permission gate dựa vào).
const GENERATED_ONLY: &[&str] = &["__add", "__new", "__describe", "__filters"];

/// (số dòng, lời báo) của mỗi chỗ dùng đường riêng của kernel trong `text`, bỏ dòng chú thích.
fn private_uses(text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (index, line) in code_lines(text) {
        let words: Vec<&str> = line.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
        if line.contains("__private") {
            found.push((
                index,
                "`autoxide_kernel::__private` is for code the kernel's macros generate, not part of the contract: \
                 use the public path"
                    .to_owned(),
            ));
        }
        if let Some(name) = GENERATED_ONLY.iter().find(|name| words.contains(name)) {
            found.push((
                index,
                format!(
                    "`{name}` is called only by code `#[endpoint]` / `routes!` generate: declare the endpoint with \
                     `#[endpoint(…)]` and list it in `routes![…]`"
                ),
            ));
        }
        // `impl Endpoint for X` (hay `impl …::http::Endpoint for X`) viết tay: chỉ `#[endpoint]` cài trait này.
        let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.starts_with("impl") && compact.contains("Endpointfor") {
            found.push((
                index,
                "`Endpoint` is implemented only by `#[endpoint]`: declare the handler with `#[endpoint(…)]`".to_owned(),
            ));
        }
    }
    found
}

/// Thư viện mà kernel dùng ĐÚNG bản thư viện khác dùng, nên `Cargo.lock` chỉ được có một bản; cặp (thư viện, thư viện
/// ghim nó). `matchit`: bộ khớp route của axum, kernel hỏi nó để báo route xung đột như axum sẽ thấy.
const SINGLE_COPY: &[(&str, &str)] = &[("matchit", "axum")];

/// `single-copy`: mỗi thư viện trong [`SINGLE_COPY`] có đúng một bản trong `Cargo.lock`.
pub fn check_single_copies(root: &Path) -> Result<Vec<Violation>, String> {
    let lock = fs::read_to_string(root.join("Cargo.lock"))
        .map_err(|error| format!("Cargo.lock: {error}"))?;
    Ok(single_copy_problems(&lock))
}

fn single_copy_problems(lock: &str) -> Vec<Violation> {
    SINGLE_COPY
        .iter()
        .filter_map(|(name, pinned_by)| {
            let wanted = format!("name = \"{name}\"");
            let copies = lock.lines().filter(|line| line.trim() == wanted).count();
            (copies > 1).then(|| Violation {
                rule: "single-copy",
                location: "Cargo.lock".to_owned(),
                message: format!(
                    "`{name}` appears {copies} times: the kernel must use the same version as {pinned_by}; align \
                     the version in [workspace.dependencies]"
                ),
            })
        })
        .collect()
}

/// File migration của module: `src/migration.rs` hay nằm trong `src/migration/`.
fn is_migration_file(file: &str) -> bool {
    file == "src/migration.rs" || file.starts_with("src/migration/")
}

/// File test của module: `tests.rs`, `*_tests.rs`, hay nằm trong thư mục `tests/`.
fn is_test_file(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    name == "tests.rs" || name.ends_with("_tests.rs") || file.contains("/tests/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thu_vien_ghim_chi_mot_ban() {
        let one = "[[package]]\nname = \"matchit\"\nversion = \"0.8.4\"\n";
        assert!(single_copy_problems(one).is_empty());
        let two = format!("{one}\n[[package]]\nname = \"matchit\"\nversion = \"0.9.0\"\n");
        let found = single_copy_problems(&two);
        assert_eq!(found.len(), 1);
        assert!(found[0].message.contains("2 times"));
        assert!(found[0].message.contains("as axum"));
    }

    // Đường riêng của kernel: `__private`, hàm dựng ẩn của lớp HTTP, `impl Endpoint for` viết tay; chú thích thì bỏ qua.
    #[test]
    fn duong_rieng_cua_kernel_bi_chan() {
        let text = "use autoxide_kernel::__private::utoipa;\nlet r = routes.__add(doc, router);\n\
                    let d = EndpointDoc::__new(p, m, o, s);\nimpl autoxide_kernel::http::Endpoint for Fake {}\n\
                    impl Endpoint for Fake {}\n// __add trong chú thích\nlet added = add(1);\n";
        let lines: Vec<usize> = private_uses(text).iter().map(|(line, _)| *line).collect();
        assert_eq!(lines, [0, 1, 2, 3, 4]);
    }
    use crate::workspace::{Dep, Package};

    // Phụ thuộc thường và phụ thuộc của test tính hai luật riêng; module chỉ còn thư viện bọc ở dev vẫn là "đã chuyển".
    #[test]
    fn thu_vien_boc_tach_phu_thuoc_thuong_va_dev() {
        let root = std::env::temp_dir().join(format!("xtask-wrapped-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("xtask")).unwrap();
        fs::create_dir_all(root.join("modules/notes/src")).unwrap();
        fs::write(root.join("modules/notes/src/lib.rs"), "pub fn module() {}\n").unwrap();
        let dep = |name: &str, kind| Dep {
            name: name.into(),
            kind,
            optional: false,
            features: Vec::new(),
        };
        let package = Package {
            name: "autoxide-notes".into(),
            license: None,
            dir: "modules/notes".into(),
            role: Role::Module,
            deps: vec![
                dep("utoipa", DepKind::Normal),
                dep("axum", DepKind::Dev),
                dep("tower", DepKind::Dev),
                dep("serde", DepKind::Normal),
            ],
        };
        let workspace = Workspace { root: root.clone(), packages: vec![package] };
        let rules: Vec<&str> =
            check(&workspace).unwrap().iter().map(|violation| violation.rule).collect();
        assert_eq!(rules, ["wrapped-libraries", "wrapped-libraries-dev"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn record_nhieu_dong_cfg_attr_module_long() {
        let text = "#[derive(\n    Clone,\n    Record,\n)]\npub(super) struct A {}\n#[cfg_attr(test, derive(Debug, Record))]\nstruct B {}\nmod inner { #[derive(autoxide_kernel::db::Record)] pub(in crate) struct C {} }\n#[derive(Debug)]\nstruct D;\n";
        let syntax = syn::parse_file(text).unwrap();
        let mut found = Vec::new();
        collect_records(
            &syntax.items,
            &module_path("src/report.rs"),
            "src/report.rs",
            false,
            &mut found,
        );
        let names: Vec<String> = found.iter().map(|(path, _)| path.join("::")).collect();
        assert_eq!(names, ["report::A", "report::B", "report::inner::C"]);
    }

    #[test]
    fn so_duong_dan_dang_ky_day_du() {
        let derived = vec![
            (vec!["entity".to_owned(), "Note".to_owned()], String::new()),
            (vec!["report".to_owned(), "Note".to_owned()], String::new()),
        ];
        let registered =
            registered_paths("vec ! [RecordInfo :: of :: < crate :: entity :: Note > ()]");
        assert!(is_registered(&derived[0].0, &registered, &derived));
        assert!(
            !is_registered(&derived[1].0, &registered, &derived),
            "đuôi `Note` của record khác không tính"
        );
        let short = registered_paths("RecordInfo :: of :: < Note > ()");
        assert!(
            !is_registered(&derived[0].0, &short, &derived),
            "tên ngắn trùng hai record: không tính"
        );
    }

    #[test]
    fn tu_cam_va_feature_testing() {
        let code = "use autoxide_kernel::migration as m;\nuse m::prelude::ConnectionTrait;\n// sea_orm trong chú thích\nlet prelude_x = 1;\n";
        let words: Vec<&str> = banned_words(code).into_iter().map(|(_, word)| word).collect();
        assert_eq!(words, ["ConnectionTrait"]);
        let manifest = "[dependencies.autoxide-kernel]\nworkspace = true\nfeatures = [\"testing\"]\n\n[dev-dependencies]\nautoxide-kernel = {\n  workspace = true,\n  features = [\"testing\"],\n}\n";
        assert_eq!(kernel_testing_lines(manifest), [3, 6]);
    }

    #[test]
    fn nhan_ra_file_test() {
        assert!(is_test_file("src/tests.rs"));
        assert!(is_test_file("src/sync_tests.rs"));
        assert!(is_test_file("src/http/tests/list.rs"));
        assert!(!is_test_file("src/service.rs"));
    }

    #[test]
    fn nhan_ra_file_migration() {
        assert!(is_migration_file("src/migration.rs"));
        assert!(is_migration_file("src/migration/m0005_fold_search_keys.rs"));
        assert!(!is_migration_file("src/service.rs"));
        assert!(!is_migration_file("src/http/migration.rs"));
        assert!(!is_migration_file("src/migration_helpers.rs"));
    }
}
