//! Mỗi luật của `cargo xtask check` / `cargo autoxide check` có một dòng "cách sửa", in ngay dưới vi phạm:
//! người mới và AI agent thấy phải làm gì mà không phải đọc mã của xtask. Tra theo tên
//! luật (phần trong `[ngoặc]` đầu dòng). Thêm luật mới thì thêm dòng ở đây — test dưới chặn quên.

/// (tên luật, cách sửa). Viết tiếng Anh: người ngoài đọc kết quả của lệnh.
const FIXES: &[(&str, &str)] = &[
    (
        "address-key",
        "Build the key with `autoxide_kernel::throttle::address_key(kind, ip)` so IPv6 clients are limited by block; if the string is already built from a bucketed value, add `// address-key: <reason>` on that line or the one above.",
    ),
    (
        "api-approval",
        "Add `approval = \"agent\"` to `#[endpoint]` (or `(\"x-approval\" = json!(\"agent\"))` to `extensions` of `#[utoipa::path]`), say in the doc that an AI agent's call waits for a person (202), then run `cargo xtask regen`; only a revocation or the caller's own small data may go in xtask/approval-allow.txt, with the reason.",
    ),
    (
        "api-closed-body",
        "Add `#[serde(deny_unknown_fields)]` to the request type, or list the operation in xtask/api-shape-allow.txt only if it is an old one waiting to be fixed.",
    ),
    (
        "api-inline-field-doc",
        "Remove the `///` doc from the `#[schema(inline)]` field (write `//` instead) and move its text to the doc of the containing type; `Option<T>` / `Vec<T>` fields may keep `///`. Then run `cargo xtask regen`.",
    ),
    (
        "api-page-params",
        "Take `limit`, `cursor` and `order` through `PageQuery` (see `Find::page`) instead of hand-written paging parameters.",
    ),
    (
        "api-param-description",
        "Put a `///` line (English) on every field of the query or path struct; it becomes the OpenAPI description.",
    ),
    (
        "api-problem",
        "Declare the error responses with the shared `Problem` body, so clients get the same error shape everywhere.",
    ),
    (
        "api-unpaged-list",
        "Return `Page<T>` (`data` + `pagination`) from any endpoint that returns a list (GET, or a write that returns one), built with `Find::page`; never `Data<Vec<T>>`.",
    ),
    (
        "arazzo",
        "Make every step of docs/arazzo.json name an `operationId` that exists in docs/openapi.json (rename it with the operation, or remove the step), with unique `workflowId` and `stepId`.",
    ),
    (
        "cargo-lock",
        "Bring Cargo.lock up to date with `cargo update --workspace` (it re-resolves only your own crates; a plain `cargo update` would also move every library to its newest version), commit it, then run the check again. A Cargo.lock copied from the Autoxide repository does not fit your workspace: let cargo write yours.",
    ),
    (
        "changelog-fragment",
        "Write the fragment as changelog.d/<name>.<section>.md with one non-empty bullet; do not edit CHANGELOG.md.",
    ),
    (
        "compile-alone",
        "Build the module with `cargo check --lib -p <crate>`: it uses an item that only the test kit (`testing`) or the server (`host`) gets, which compiles inside a workspace where those are on. Take the tenant context you are handed, or `TenantDirectory` with a reason declared in `Manifest::cross_tenant`.",
    ),
    (
        "conflict-markers",
        "Keep the wanted text and delete the `<<<<<<<`, `=======` and `>>>>>>>` lines the message names (they are left by a merge), then commit; do not silence the rule.",
    ),
    (
        "cross-tenant",
        "Add the key of the new `CrossTenant` reason as one line of xtask/cross-tenant-baseline.txt (and have the change reviewed independently: it widens what the module reaches), or remove the line of a reason no module declares any more. A kernel reason is named `kernel.<reason>`. Sweeping every tenant under a free-text reason (`.all_tenants(\"…\")`, `all_tenants_in`) is gone: declare a `CrossTenant` in `Manifest::cross_tenant` and call `sweep_all_tenants(&REASON)?`.",
    ),
    (
        "dependency",
        "Remove the dependency the message names: modules talk to each other only through `autoxide_<module>::api`, and the kernel depends on no module. Move the shared type into `api` or the kernel.",
    ),
    (
        "deploy-metrics",
        "Make every metric name used in deploy/prometheus and deploy/grafana one that the code records with `metrics::counter!`/`gauge!`/`histogram!`, and give every `- alert:` an `action:` line.",
    ),
    (
        "deprecated-note",
        "Write `#[deprecated(since = \"0.x.0\", note = \"use `<replacement>` instead\")]` in English, always naming the replacement.",
    ),
    (
        "doc-language",
        "Write `///` and `//!` lines of public items in English; put Vietnamese notes in plain `//` comments.",
    ),
    (
        "doc-links",
        "Point the link at a file tracked by git (relative to the Markdown file, or `/…` from the repository root) and the `#anchor` at an existing heading, written as GitHub makes it: lower case, punctuation removed, spaces turned into `-`, `-1`, `-2`… for repeated headings; web links are not checked.",
    ),
    (
        "docs-english-only",
        "Delete the `.vi.md` file: documents are English only, and only `README.vi.md` has a Vietnamese version.",
    ),
    ("docs-required", "Add the missing document the message names."),
    (
        "docs-translation",
        "Keep `README.md` and `README.vi.md` in sync: change both in the same commit.",
    ),
    (
        "entity-tenant",
        "Add a `tenant_id` column to the entity (a tenant-level table); only control-plane tables, listed in the module's `control_plane_tables`, may go without.",
    ),
    (
        "env-access",
        "Do not call `std::env::var`; declare a `Setting` and read it through `ConfigReader`.",
    ),
    (
        "error-code-prefix",
        "Prefix the error code of a module with `<module>.` (for example `notes.title_taken`), in snake_case.",
    ),
    (
        "event-payload",
        "Declare the event with `EventInfo::of::<Payload>(description)`, where `Payload` implements `Event` and has `#[derive(Serialize, Schema)]` (a record snapshot is `autoxide_kernel::event::Change<Snapshot>`), record that same type with `Outbox::record`, then run `cargo xtask regen`.",
    ),
    ("event-payload-experimental", "Same fix as `event-payload`."),
    (
        "exhaustive",
        "Add `#[non_exhaustive]` and a constructor (a type built by struct literal or matched exhaustively in another crate gets the constructor first); a type closed by nature goes in xtask/exhaustive-allow.txt as `<file> <Type> # <one-line reason>`.",
    ),
    (
        "feature-set",
        "Add the missing feature to the line of that library in crates/features/Cargo.toml (new line if it has none; for xtask or autoxide-cli: [workspace.dependencies] or crates/cli/Cargo.toml). A feature of a workspace crate or one only tests need: turn it on under [dev-dependencies] of the crates named.",
    ),
    ("file-length", "Split the file by responsibility into child modules (move code only)."),
    (
        "generated-file",
        "Run `cargo xtask regen` and commit the files it rewrites; never edit a generated file by hand.",
    ),
    (
        "host-tier",
        "Use the stable path of the kernel in a module (`autoxide_kernel::<module>::…`) and `autoxide_host::…` in the binary; remove the `host` feature from the crate's Cargo.toml. `autoxide_kernel::host` is the internal tier, used only by `autoxide-host`.",
    ),
    (
        "i18n",
        "Add the error code to the module's `locales/vi.json` (the code is the i18n key) and list it in `Manifest::translation`; a translation for a code that no longer exists is deleted from the file.",
    ),
    (
        "i18n-field",
        "Give field messages a stable i18n key; do not build them with `format!` at the call site.",
    ),
    (
        "layout",
        "Move the crate to crates/kernel, crates/host, crates/testkit, crates/app, crates/cli, modules/<name> or xtask.",
    ),
    ("license", "Add `license.workspace = true` to the crate's Cargo.toml."),
    (
        "lint-allow",
        "Remove the `#[allow(clippy::unwrap_used …)]` from src/; return an error instead. Only `#[cfg(test)]` code and tests/ may allow them.",
    ),
    ("lints", "Add `[lints]` with `workspace = true` to the crate's Cargo.toml."),
    (
        "mcp-approval",
        "Add `.requires_approval_for_agent()` to the destructive tool, matching `approval = \"agent\"` on its REST endpoint, then run `cargo xtask regen`.",
    ),
    (
        "mcp-page-count",
        "Make the MCP list tool take the same `limit`/`cursor` as the REST endpoint and return `pagination`.",
    ),
    (
        "mcp-parity",
        "Add the MCP tool for the REST operation with the same permissions (name `<module>.<name>`, or a line in mcp-parity-pairs.txt when the names differ), or make the permissions equal; a deliberate gap of these two goes in mcp-parity-allow.txt with a reason, and the file only shrinks. Both files are in xtask/ of this repository, or next to the Cargo.toml of a module in its own repository. A tool missing `version` has no exception: add the input.",
    ),
    (
        "mcp-principal",
        "Pass the `principal` into the service call from the MCP tool, so it cannot do more than REST with the same permission.",
    ),
    (
        "mcp-tool-contract",
        "Return a typed result from the tool: a struct deriving `Schema` (or `autoxide_kernel::mcp::Deleted` for a deletion) instead of `serde_json::json!`, then run `cargo xtask regen`; a missing title or hint means docs/mcp-tools.json is stale (run `cargo xtask regen`).",
    ),
    ("metric-labels", "Use labels from a small fixed set (an enum), never ids or raw paths."),
    (
        "migration-legacy",
        "Write the migration with `autoxide_kernel::migration::{Migration, Plan}` (data steps as `DataStep`), not `MigrationTrait` / `SchemaManager` (removed).",
    ),
    (
        "migration-safety",
        "Expand now, contract later: add the new table or a nullable column (or one with a default), copy the data, and drop or rename the old shape in a migration of a LATER release. For a deliberate contract step (or a table created in the same migration), add `// migration-safety: <why>` on the line or just above it.",
    ),
    (
        "module-name",
        "Set `[package.metadata.autoxide] module` in Cargo.toml to the name the module gives `Manifest::new`.",
    ),
    (
        "osv-ignores",
        "Make the advisory ids in osv-scanner.toml (`[[IgnoredVulns]]`) and the `ignore` list in deny.toml identical: add or remove the entry in both files.",
    ),
    (
        "outside-plan",
        "Drop `.allowed_outside_plan()`: a job of a module the tenant's plan leaves out waits. Only finishing the deletion of a person's data may run anyway; such a job kind is added to `ALLOWED` in xtask/src/outside_plan.rs, after an independent review. Name the kind by its constant and write `JobRegistration::new(KIND, …).allowed_outside_plan()`, or call it on a variable declared once as `let x = JobRegistration::new(KIND, …)`; one call for each kind.",
    ),
    (
        "permission-first",
        "Call `principal.require(&PERMISSION)?` (or the same check the service runs first) before parsing the page request, so a caller without the permission gets 403, not 422; if the order is intended, add `// permission-first: <reason>` above the `fn`.",
    ),
    (
        "permission-prefix",
        "Name every permission of the module `<module>.<action>` (`notes.read`, `notes.write`) in `Permission::new(\"…\", …)` / `ScopedPermission::new(\"…\", …)`; administrators grant it by that name, so it must not collide with another module's.",
    ),
    (
        "private-paths",
        "Use the public path (`autoxide_kernel::db::…`, `autoxide_kernel::http::…`); `__private` is only for code the kernel's macros generate.",
    ),
    (
        "program-name",
        "Write the command as `{program} …` in an error message or its translation (filled with the program's name), or build it with `autoxide_kernel::program::command(\"…\")` in other text.",
    ),
    (
        "raw-database",
        "Query through `tenant.db()` (the kernel `db` layer filters by tenant); control-plane tables through `context.kernel::<ControlPlane>()`. In the Autoxide repository, old modules stay in xtask/library-baseline.txt until converted.",
    ),
    (
        "raw-sql",
        "Express the query with the `autoxide_kernel::db` builder (`find`, `select`, `sub`, `group_by`); keep `db.sql` only where it is measured to be slow, with a tenant-isolation test and the reason recorded: in the Autoxide repository in docs/DECISIONS.md, elsewhere as `// raw-sql: <reason>` on that line or in the comment block right above it.",
    ),
    (
        "raw-statement",
        "Build hand-written SQL with `autoxide_kernel::database::statement`, not `Statement::from_sql_and_values`.",
    ),
    (
        "record-registered",
        "Add `RecordInfo::of::<Name>()` to the module's `Manifest::records()`, so the startup check compares the record with its table.",
    ),
    (
        "rust-free-paths",
        "Fix scripts/rust-free-paths.txt, the files whose change skips the Rust build and tests: write a pattern with `*` as its only wildcard; for a file that Rust reads (a crate directory, `include_str!`, a test that reads it at run time) or that cargo fmt, `cargo xtask api-diff` or cargo deny reads, add a `!<path>` exception above the line that matches it, or remove that line.",
    ),
    (
        "rust-readers",
        "Keep READERS in xtask/src/affected/readers.rs in step with the code: for a file that now reads outside its crate at run time, add `reads(\"<file>\", &[\"<path it reads>\", …])` (a folder ends with `/`; use `reruns_check` for a test that reruns a rule of `cargo xtask check` on the repository); name the paths of an entry that lists none; remove the entry of a file that no longer reads outside its crate. A path a test reads is never documentation only: if scripts/rust-free-paths.txt lists it, remove it there.",
    ),
    (
        "scoped-check",
        "Check a unit-level permission at the record's unit: `principal.require_at` / `require_write_at` / `check` for one record, `principal.scope` for a list, `principal.default_unit` for a new record's unit; `may_attempt` is only the early check. Declare it `const X: ScopedPermission = ScopedPermission::new(..)`, never typed `Permission`. If holding it anywhere is enough on purpose, add `// scoped-check: <reason>` above the line.",
    ),
    (
        "setting-tier",
        "Keep one list of stable settings: a setting marked `.stable()` in code must be in the stable settings table of docs/COMPATIBILITY.md, and the other way round; at most 60, each with a full English description. Then run `cargo xtask regen`.",
    ),
    (
        "single-copy",
        "Use the same version as the library that pins it (for `matchit`: the one axum uses); align it in [workspace.dependencies] so Cargo.lock keeps one copy.",
    ),
    (
        "site-links",
        "Declare a `TenantSetting::link(…)` that names this `AUTOXIDE_…_URL` setting (so each tenant can set its own page), or add the variable to NOT_SITE_LINKS in xtask/src/site_links.rs if it is a partner API or platform address.",
    ),
    (
        "stable-signatures",
        "Do not use a wrapped library's type (crates/cli/wrapped-libraries.txt) in a stable public item: use the kernel's own type (or a kernel wrapper).",
    ),
    (
        "stable-signatures-module",
        "Do not name an item of a module crate in the stable surface of the kernel, the test kit or `autoxide` (a `pub use`, or a type in a signature): keep it inside the module and reach it through `autoxide_<module>::api` from code that depends on the module. The quick gate skips `cargo xtask stable-signatures` when only modules change, which is safe only while this holds.",
    ),
    (
        "stable-signatures-unstable",
        "Do not take or return an `unstable::` type in a stable public item: gate the item with `#[cfg(feature = \"unstable\")]`, move it under `unstable::`, or give the type a stable path by a recorded decision.",
    ),
    (
        "stable-surface",
        "A new `pub` item is reachable from outside the crate but is not in xtask/stable-surface.txt: make it `pub(crate)`, move it under `unstable::` / `host::`, or add its path to the list on purpose (that makes it a stable contract, recorded in docs/DECISIONS.md).",
    ),
    (
        "stable-surface-list",
        "Fix or remove the line in xtask/stable-surface.txt: it matches no public path (a typo). If a stable item was removed or renamed, that is a break: keep the old path working.",
    ),
    (
        "tenant-context",
        "Use the `TenantContext` / `JobContext` the kernel hands the module (the request, job or event carries it); build or change one only in tests, through the test kit.",
    ),
    (
        "tenant-scope",
        "Add `.scoped(&tenant)` to the query; if scanning every tenant is on purpose, add `// tenant-scope: <reason>` above it.",
    ),
    (
        "test-binary",
        "Add the test file under tests/integration/ and a `mod <name>;` line in tests/integration/main.rs; do not create tests/<name>.rs.",
    ),
    (
        "test-needle",
        "Search for something a random id cannot contain: a letter outside a-f, a space, `=`, `:`, or a string of 12 characters or more (`ada@example.com`, `:4242`, not `ada` or `4242`).",
    ),
    (
        "testing-feature",
        "Remove `features = [\"testing\"]` from the dependency on `autoxide-kernel`; tests get direct table access through `autoxide_testkit::all_tenants`.",
    ),
    (
        "toolchain",
        "Change the Rust version in rust-toolchain.toml, `rust-version` in the root Cargo.toml, examples/external-module (channel and rust-version) and the Dockerfile `ARG RUST_VERSION` together; once rustc has `--jobs-frontend` on stable, turn it on in .cargo/config.toml and measure again.",
    ),
    (
        "unstable-feature",
        "Enable the kernel's experimental tier in the crate's Cargo.toml: `autoxide-kernel = { workspace = true, features = [\"unstable\"] }` under [dependencies] (outside this repository: `features = [\"unstable\"]` on the `autoxide-kernel` line).",
    ),
    (
        "wrapped-libraries",
        "Remove the dependency from the module's Cargo.toml and use the kernel layer instead (`autoxide_kernel::db` with `#[derive(Record)]` for queries; see docs/MODULE_GUIDE.md); a module not yet converted stays in xtask/library-baseline.txt until its cluster is converted.",
    ),
    (
        "wrapped-paths",
        "Use `autoxide_kernel::db` instead of `sea_orm`; write migrations as `autoxide_kernel::migration::{Migration, Plan}` (data steps as `DataStep`, SQL through `MigrationDb::sql`).",
    ),
];

/// Cách sửa của một luật, nếu có.
pub fn fix(rule: &str) -> Option<&'static str> {
    FIXES.iter().find(|(name, _)| *name == rule).map(|(_, fix)| *fix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bang_xep_theo_ten_va_khong_trung() {
        let names: Vec<&str> = FIXES.iter().map(|(name, _)| *name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(names, sorted, "keep FIXES sorted by rule name, one line per rule");
    }

    /// Mọi tên luật xuất hiện trong mã của xtask (`rule: "…"`, `const RULE: &str = "…"`, danh sách
    /// `RULES`) phải có cách sửa — thêm luật mà quên dòng gợi ý thì test này đỏ.
    /// Luật dùng chung một danh sách hay một bước với luật khác vẫn có câu sửa riêng, khớp đúng vi phạm của nó.
    #[test]
    fn luat_cung_buoc_co_cach_sua_rieng() {
        assert!(fix("rust-readers").unwrap().contains("READERS"));
        assert!(fix("rust-free-paths").unwrap().contains("`!<path>` exception"));
        assert!(fix("stable-signatures-module").unwrap().contains("module crate"));
        assert!(fix("stable-signatures").unwrap().contains("wrapped library"));
    }

    #[test]
    fn moi_luat_co_cach_sua() {
        let mut missing = Vec::new();
        // Luật nằm ở thư viện này và ở `xtask` của repo core (bản cài từ tag git không có `xtask` cạnh nó).
        let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut stack: Vec<_> = [here.join("src"), here.join("../../xtask/src")]
            .into_iter()
            .filter(|dir| dir.exists())
            .collect();
        while let Some(path) = stack.pop() {
            for entry in std::fs::read_dir(&path).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for rule in rule_names(&text) {
                        if fix(&rule).is_none() && !missing.contains(&rule) {
                            missing.push(rule);
                        }
                    }
                }
            }
        }
        assert!(missing.is_empty(), "rules without a fix line in hints.rs: {missing:?}");
    }

    /// Tên luật viết cạnh `rule:`, `RULE: &str =` hay trong `RULES: &[&str] = &[…]` (ngoài test).
    fn rule_names(text: &str) -> Vec<String> {
        let code = text.split("#[cfg(test)]").next().unwrap_or(text);
        let mut names = Vec::new();
        for marker in ["rule: \"", "RULE: &str = \""] {
            for part in code.split(marker).skip(1) {
                if let Some(name) = part.split('"').next() {
                    names.push(name.to_owned());
                }
            }
        }
        if let Some(list) = code.split("const RULES: &[&str] = &[").nth(1) {
            let list = list.split("];").next().unwrap_or("");
            for item in list.split('"').skip(1).step_by(2) {
                names.push(item.to_owned());
            }
        }
        // Tên có dấu chấm (`response.property_removed`…) là luật của api-diff, không phải vi phạm của `check`.
        names.retain(|name| !name.is_empty() && !name.contains([' ', '.']));
        names
    }
}
