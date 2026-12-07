//! Việc không có một cách sửa máy móc: công cụ chỉ chỉ chỗ và trỏ tới mục của `docs/UPGRADING-1.0.md`.

use crate::source::{Source, find_word, is_ident_byte};

use super::edit::Log;
use super::endpoint::matching;

/// (chuỗi cần tìm, phải là tên trọn vẹn, mục tài liệu, lời nhắn).
const PATTERNS: &[(&str, bool, &str, &str)] = &[
    (
        "sea_orm",
        true,
        "database",
        "SeaORM is no longer reachable from a module: declare the table as `#[derive(Record)]` and query through \
         `tenant.db()` (`find`, `insert`, `update`, `delete`, `sql`)",
    ),
    (
        "sea_query",
        true,
        "database",
        "sea-query is no longer reachable from a module: build conditions with the column constants of \
         `#[derive(Record)]` (`Record::COLUMN.eq(…)`) or `db.sql(…)`",
    ),
    (
        ".scoped(",
        false,
        "database",
        "`.scoped(&tenant)` is gone: the handle `tenant.db()` adds the tenant filter to every query itself",
    ),
    (
        "TenantScoped",
        true,
        "database",
        "`TenantScoped` is kernel-internal: declare the record with `#[record(scope = tenant)]`",
    ),
    ("ScopeExt", true, "database", "`ScopeExt` is kernel-internal: query through `tenant.db()`"),
    ("fetch_page", true, "database", "`fetch_page` is gone: page with `Find::page(column, &page)`"),
    ("fetch_page_by", true, "database", "`fetch_page_by` is gone: page with `Find::page_by`"),
    (
        "fetch_page_tiers",
        true,
        "database",
        "`fetch_page_tiers` is gone: page with `Find::page_tiers`",
    ),
    ("total_of", true, "database", "`pagination::total_of` is gone: count with `Find::count()`"),
    (
        "tenant.database()",
        false,
        "database",
        "`TenantContext::database()` is gone: use `tenant.db().read()` / `.begin_write()`",
    ),
    (
        "job.database.write()",
        false,
        "database",
        "a job reaches the database through `job.all_tenants(\"<reason>\")` (a database-wide job) or `job.tenant`, \
         not `job.database.write()`",
    ),
    (
        "executor_for_tests",
        true,
        "testkit",
        "`db::executor_for_tests` is gone: use `autoxide_testkit::all_tenants(&database)`",
    ),
    (
        "MigrationTrait",
        true,
        "migrations",
        "`MigrationTrait` / `SchemaManager` are gone: write the migration as `migration::Migration` (`up` / `down` \
         record steps in a `Plan`), keeping its name",
    ),
    ("SchemaManager", true, "migrations", "`SchemaManager` is gone: record the steps in a `Plan`"),
    (
        "utoipa::path",
        false,
        "http",
        "convert this `#[utoipa::path]` to `#[endpoint(…)]` by hand (see the message above it, if any)",
    ),
    (
        "OpenApiRouter",
        true,
        "http",
        "`OpenApiRouter` is gone: build routes with `routes![…]` (`autoxide_kernel::http::Routes`)",
    ),
    (
        "verify_callback",
        true,
        "connectors",
        "`IdentityVerifier::verify_callback` is gone: implement `verify_signed_callback(tenant, &Headers, body)`",
    ),
    (
        "on_switch",
        true,
        "tenancy",
        "`Relocation::on_switch` is gone: contribute `dyn SwitchHook` in `start`",
    ),
    (
        "renamed_from",
        true,
        "settings",
        "`Setting::renamed_from` is gone: a renamed setting is read only under its new name",
    ),
    (
        "formerly",
        true,
        "settings",
        "`TenantSetting::formerly` is gone: a renamed setting is read only under its new name",
    ),
    (
        "ValidationErrors",
        true,
        "validation",
        "the kernel no longer converts `validator::ValidationErrors`: derive the kernel's `Validate`",
    ),
    (
        "insert_all",
        true,
        "testkit",
        "`bench_seed::insert_all` is gone: use `insert_records` with `#[derive(Record)]` rows",
    ),
    (".weekday()", false, "time", "`Date::weekday` is gone: use `Date::day_of_week`"),
];

/// Thư viện module không còn khai (gốc đường dẫn → mục tài liệu).
const LIBRARIES: &[(&str, &str)] = &[
    ("axum", "http"),
    ("utoipa", "http"),
    ("utoipa_axum", "http"),
    ("validator", "validation"),
    ("jiff", "time"),
    ("async_trait", "dependencies"),
];

/// Hàm cũ của trait `Module` (0.21); 1.0 chỉ còn `manifest`, `configure`, `start`, `dormant`.
const MODULE_FUNCTIONS: [&str; 4] = ["manifest", "configure", "start", "dormant"];

pub(crate) fn scan(raw: &str, code: &str, is_test: bool, log: &mut Log) {
    let nontest = Source::new(raw).code;
    for (needle, word, section, message) in PATTERNS {
        let found = if *word {
            find_word(code, needle)
        } else {
            code.match_indices(needle).map(|(at, _)| at).collect()
        };
        for at in found {
            // `sea_orm` đứng sau `::` (đường dẫn của crate khác) không phải SeaORM của module.
            if *word && code[..at].ends_with("::") && !needle.contains("::") {
                continue;
            }
            // `Permission::new(…).scoped()` (không đối số) là quyền theo phạm vi, không phải bộ lọc khách cũ.
            if *needle == ".scoped(" && code[at + needle.len()..].starts_with(')') {
                continue;
            }
            // Test (feature `testing` của testkit) vẫn với tới `TenantContext::database()`.
            if *needle == "tenant.database()" && (is_test || !nontest[at..].starts_with(needle)) {
                continue;
            }
            log.finding(raw, at, section, (*message).to_owned());
        }
    }
    for (library, section) in LIBRARIES {
        for at in find_word(code, library) {
            if code[..at].ends_with("::") || !code[at + library.len()..].starts_with("::") {
                continue;
            }
            log.finding(
                raw,
                at,
                section,
                format!("`{library}` is no longer a dependency of a module: use the kernel's own type (see the guide)"),
            );
        }
    }
    module_functions(raw, code, log);
}

/// `fn name(&self)`, `fn routes(&self)`… trong `impl Module for …`.
fn module_functions(raw: &str, code: &str, log: &mut Log) {
    for at in find_word(code, "Module") {
        let before = code[..at].trim_end();
        if !before.ends_with("impl") || !code[at..].starts_with("Module for ") {
            continue;
        }
        let Some(open) = code[at..].find('{').map(|p| at + p) else {
            continue;
        };
        let Some(close) = matching(code, open) else {
            continue;
        };
        let body = &code[open..close];
        for (offset, _) in body.match_indices("fn ") {
            if offset > 0 && is_ident_byte(body.as_bytes()[offset - 1]) {
                continue;
            }
            let name: String = body[offset + 3..]
                .chars()
                .take_while(|char| char.is_ascii_alphanumeric() || *char == '_')
                .collect();
            if name.is_empty() || MODULE_FUNCTIONS.contains(&name.as_str()) {
                continue;
            }
            log.finding(
                raw,
                open + offset,
                "module-trait",
                format!(
                    "`Module::{name}` is gone: declare it in `manifest()` (`Manifest::…`) or register it in `start` \
                     (`context.…`)"
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::mask;

    fn sections(raw: &str) -> Vec<(usize, &'static str)> {
        let mut log = Log::default();
        scan(raw, &mask(raw), false, &mut log);
        log.findings.iter().map(|finding| (finding.line, finding.section)).collect()
    }

    #[test]
    fn chi_cho_viec_phai_tu_lam() {
        let raw = "use sea_orm::EntityTrait;\n// sea_orm trong comment không tính\n\
                   impl Module for M {\n    fn manifest(&self) -> Manifest { todo() }\n    fn name(&self) -> &str { \"m\" }\n}\n\
                   fn f() { axum::Json(1); tenant.database(); other::sea_orm::X; }\n";
        assert_eq!(
            sections(raw),
            [(1, "database"), (7, "database"), (7, "http"), (5, "module-trait")]
        );
    }
}
