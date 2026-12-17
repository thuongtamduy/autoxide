use super::*;
use crate::workspace::Dep;

const GOOD_MANIFEST: &str = "[package]\nname = \"x\"\n\n[lints]\nworkspace = true\n";

fn package(name: &str, dir: &str, deps: &[(&str, DepKind)]) -> Package {
    Package {
        name: name.to_owned(),
        license: Some(LICENSE.to_owned()),
        dir: dir.to_owned(),
        role: Role::from_dir(dir),
        deps: deps
            .iter()
            .map(|(name, kind)| Dep {
                name: (*name).to_owned(),
                kind: *kind,
                optional: false,
                features: Vec::new(),
            })
            .collect(),
    }
}

/// Workspace mẫu đủ các vai; `extra` thêm dependency cho từng crate theo tên.
fn workspace(extra: &[(&str, &str, DepKind)]) -> Workspace {
    let layout = [
        ("autoxide-kernel", "crates/kernel"),
        ("autoxide-testkit", "crates/testkit"),
        ("autoxide-host", "crates/host"),
        ("autoxide", "crates/app"),
        ("autoxide-auth", "modules/auth"),
        ("autoxide-audit", "modules/audit"),
        ("xtask", "xtask"),
    ];
    let packages = layout
        .iter()
        .map(|(name, dir)| {
            let deps: Vec<(&str, DepKind)> = extra
                .iter()
                .filter(|(from, _, _)| from == name)
                .map(|(_, to, kind)| (*to, *kind))
                .collect();
            package(name, dir, &deps)
        })
        .collect();
    Workspace { root: "/repo".into(), packages }
}

fn rules(violations: &[Violation]) -> Vec<&'static str> {
    violations.iter().map(|violation| violation.rule).collect()
}

// --- manifest ---

#[test]
fn manifest_dung_thi_khong_vi_pham() {
    let package = package("autoxide-kernel", "crates/kernel", &[]);
    assert_eq!(check_manifest(&package, GOOD_MANIFEST), []);
}

#[test]
fn crate_o_vi_tri_la_bi_bao() {
    let package = package("stray", "libs/stray", &[]);
    assert_eq!(rules(&check_manifest(&package, GOOD_MANIFEST)), ["layout"]);
}

#[test]
fn thieu_hoac_sai_license_bi_bao() {
    let mut package = package("autoxide-kernel", "crates/kernel", &[]);
    package.license = None;
    assert_eq!(rules(&check_manifest(&package, GOOD_MANIFEST)), ["license"]);
    package.license = Some("MIT".to_owned());
    assert_eq!(rules(&check_manifest(&package, GOOD_MANIFEST)), ["license"]);
}

#[test]
fn thieu_lints_workspace_bi_bao() {
    let package = package("autoxide-kernel", "crates/kernel", &[]);
    for manifest in [
        "[package]\nname = \"x\"\n",
        // `workspace = true` của section khác không được tính.
        "[package]\nversion.workspace = true\n\n[dependencies]\nserde = { workspace = true }\n",
        "[lints]\n# workspace = true\n",
        "[lints.clippy]\nunwrap_used = \"deny\"\n",
    ] {
        assert_eq!(rules(&check_manifest(&package, manifest)), ["lints"], "{manifest}");
    }
}

#[test]
fn cac_cach_viet_lints_workspace_deu_duoc_nhan() {
    for manifest in [
        "[lints]\nworkspace = true\n",
        "[lints]\nworkspace=true # dùng lint chung\n",
        "lints.workspace = true\n\n[package]\nname = \"x\"\n",
    ] {
        assert!(inherits_workspace_lints(manifest), "{manifest}");
    }
}

// --- dependency ---

#[test]
fn chieu_phu_thuoc_hop_le() {
    let workspace = workspace(&[
        ("autoxide-kernel", "autoxide-testkit", DepKind::Dev),
        ("autoxide-testkit", "autoxide-kernel", DepKind::Normal),
        ("autoxide-auth", "autoxide-kernel", DepKind::Normal),
        ("autoxide-auth", "autoxide-testkit", DepKind::Dev),
        ("autoxide-audit", "autoxide-auth", DepKind::Normal),
        ("autoxide", "autoxide-kernel", DepKind::Normal),
        ("autoxide", "autoxide-auth", DepKind::Normal),
        ("autoxide", "autoxide-audit", DepKind::Normal),
        ("autoxide", "autoxide-testkit", DepKind::Dev),
        ("autoxide-host", "autoxide-kernel", DepKind::Normal),
        ("autoxide-host", "autoxide-testkit", DepKind::Dev),
        ("autoxide", "autoxide-host", DepKind::Normal),
        // Thư viện ngoài không thuộc phạm vi luật này.
        ("xtask", "serde", DepKind::Normal),
    ]);
    assert_eq!(check_dependencies(&workspace), []);
}

#[test]
fn chieu_phu_thuoc_bi_cam() {
    let forbidden = [
        ("autoxide-kernel", "autoxide-auth", DepKind::Normal),
        ("autoxide-kernel", "autoxide-auth", DepKind::Dev),
        ("autoxide-testkit", "autoxide-auth", DepKind::Normal),
        ("autoxide-auth", "autoxide", DepKind::Normal),
        ("autoxide-auth", "autoxide-testkit", DepKind::Normal),
        ("autoxide-auth", "autoxide-testkit", DepKind::Build),
        ("autoxide", "autoxide-testkit", DepKind::Normal),
        ("autoxide", "xtask", DepKind::Dev),
        ("xtask", "autoxide-kernel", DepKind::Normal),
        // Chỉ binary dùng `autoxide-host`.
        ("autoxide-auth", "autoxide-host", DepKind::Normal),
        ("autoxide-auth", "autoxide-host", DepKind::Dev),
        ("autoxide-kernel", "autoxide-host", DepKind::Dev),
        ("autoxide-testkit", "autoxide-host", DepKind::Normal),
        ("autoxide-host", "autoxide-auth", DepKind::Normal),
    ];
    for case in forbidden {
        let violations = check_dependencies(&workspace(&[case]));
        assert_eq!(rules(&violations), ["dependency"], "{case:?}");
        assert_eq!(violations[0].location, {
            let (from, _, _) = case;
            let workspace = workspace(&[]);
            format!("{}/Cargo.toml", workspace.package(from).unwrap().dir)
        });
    }
}

// --- lint-allow ---

#[test]
fn noi_lint_an_toan_trong_src_bi_bao() {
    let package = package("autoxide-kernel", "crates/kernel", &[]);
    for line in [
        "#![allow(clippy::unwrap_used)]",
        "#[allow(clippy::expect_used)]",
        "    #[allow(clippy::panic)]",
        "#[allow(unsafe_code)]",
        "#[expect(clippy::unwrap_used, reason = \"x\")]",
        "#[cfg_attr(not(test), allow(clippy::todo))]",
        "#[allow(dead_code, clippy::dbg_macro)]",
        "#[allow(clippy::unimplemented)]",
    ] {
        let violations = check_lint_allows(&package, "src/lib.rs", &format!("\n{line}\n"));
        assert_eq!(rules(&violations), ["lint-allow"], "{line}");
        assert_eq!(violations[0].location, "crates/kernel/src/lib.rs:2");
    }
    // Một dòng nới nhiều lint thì báo từng lint.
    let both = "#![allow(clippy::unwrap_used, clippy::expect_used)]";
    assert_eq!(check_lint_allows(&package, "src/lib.rs", both).len(), 2);
}

#[test]
fn lint_khac_va_code_thuong_khong_bi_bao() {
    let package = package("autoxide-kernel", "crates/kernel", &[]);
    let text = "\
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
#[allow(clippy::panic_in_result_fn)]
#[deny(clippy::unwrap_used)]
// #[allow(clippy::unwrap_used)] chỉ là chú thích
let message = \"do not allow(clippy::unwrap_used) here\";
let value = result.expect(\"clippy::expect_used bắt dòng này, không phải xtask\");
";
    assert_eq!(check_lint_allows(&package, "src/lib.rs", text), []);
}

// --- env-access ---

#[test]
fn doc_bien_moi_truong_truc_tiep_bi_bao() {
    for (name, dir) in [
        ("autoxide-kernel", "crates/kernel"),
        ("autoxide", "crates/app"),
        ("autoxide-auth", "modules/auth"),
    ] {
        let package = package(name, dir, &[]);
        for line in [
            "let url = std::env::var(\"DATABASE_URL\")?;",
            "    if env::var_os(\"DEBUG\").is_some() {",
            "for (name, value) in std::env::vars() {",
            "for (name, value) in std::env::vars_os() {",
        ] {
            let violations = check_env_access(&package, "src/service.rs", line);
            assert_eq!(rules(&violations), ["env-access"], "{name}: {line}");
        }
    }
}

#[test]
fn noi_duoc_phep_doc_bien_moi_truong() {
    let line = "for (name, value) in std::env::vars_os() {";
    // File nguồn cấu hình của kernel.
    let kernel = package("autoxide-kernel", "crates/kernel", &[]);
    assert_eq!(check_env_access(&kernel, "src/config/source.rs", line), []);
    // Cùng tên file ở crate khác thì không được miễn.
    let app = package("autoxide", "crates/app", &[]);
    assert_eq!(rules(&check_env_access(&app, "src/config/source.rs", line)), ["env-access"]);
    // Công cụ: testkit đọc TEST_DATABASE_URL, xtask đọc CARGO.
    for (name, dir) in [("autoxide-testkit", "crates/testkit"), ("xtask", "xtask")] {
        assert_eq!(check_env_access(&package(name, dir, &[]), "src/lib.rs", line), []);
    }
}

#[test]
fn code_khong_doc_moi_truong_thi_khong_bi_bao() {
    let kernel = package("autoxide-kernel", "crates/kernel", &[]);
    let text = "\
// std::env::var(\"X\") trong chú thích
let directory = std::env::temp_dir();
let arguments: Vec<String> = std::env::args().collect();
let version = env!(\"CARGO_PKG_VERSION\");
";
    assert_eq!(check_env_access(&kernel, "src/lib.rs", text), []);
}

// --- module source ---

fn auth() -> Package {
    package("autoxide-auth", "modules/auth", &[])
}

fn check(file: &str, text: &str) -> Vec<Violation> {
    check_module_source(&auth(), file, text, &["autoxide_audit".to_owned()])
}

#[test]
fn handler_va_tool_goi_database_bi_bao() {
    for (file, line) in [
        ("src/http.rs", "    let read = service.database.read();"),
        ("src/http/entries.rs", "    let rows = Entity::find().all(state.database.read()).await?;"),
        ("src/tools.rs", "    let transaction = service.database.begin_write().await?;"),
        ("src/tools/notes.rs", "    let connection = self.database.write();"),
    ] {
        assert_eq!(rules(&check(file, line)), ["handler-database"], "{file}: {line}");
    }
}

#[test]
fn database_trong_service_va_test_khong_bi_bao() {
    let line = "    let read = self.database.read();";
    for file in ["src/service.rs", "src/http/tests.rs", "src/tools/tests/mod.rs"] {
        assert_eq!(check(file, line), [], "{file}");
    }
    // Test ở cuối file handler, và dòng chỉ nhắc tới database mà không mở kết nối.
    let text =
        "fn handler() {}\n\n#[cfg(test)]\nmod tests {\n    let r = app.database.read();\n}\n";
    assert_eq!(check("src/http.rs", text), []);
    assert_eq!(
        check("src/http.rs", "    let events = recorded_events(&services.database).await;"),
        []
    );
}

#[test]
fn lib_rs_dung_khuon_thi_khong_vi_pham() {
    let text = "\
//! Module auth.

pub mod api;
mod entity;
pub(crate) mod service;

pub fn module() -> AuthModule {
    AuthModule
}

struct AuthModule;

impl AuthModule {
    pub fn name(&self) -> &'static str {
        \"auth\"
    }
}
";
    assert_eq!(check("src/lib.rs", text), []);
}

#[test]
fn lib_rs_mo_thua_ra_ngoai_bi_bao() {
    for line in [
        "pub mod entity;",
        "pub mod service;",
        "pub use entity::user::Model;",
        "pub struct AuthModule;",
        "pub fn helper() {}",
        "pub mod api {",
        "pub const X: u8 = 1;",
    ] {
        let violations = check("src/lib.rs", &format!("mod a;\n{line}\n"));
        assert_eq!(rules(&violations), ["module-surface"], "{line}");
        assert_eq!(violations[0].location, "modules/auth/src/lib.rs:2");
    }
}

#[test]
fn pub_o_file_khac_lib_rs_khong_thuoc_luat_be_mat() {
    // `pub` trong một module riêng tư (`mod service;`) không lọt ra ngoài crate.
    assert_eq!(check("src/service.rs", "pub struct Service;\npub fn run() {}\n"), []);
}

#[test]
fn macro_export_bi_bao_o_moi_file() {
    let text = "#[macro_export]\nmacro_rules! m { () => {}; }\n";
    assert_eq!(rules(&check("src/util.rs", text)), ["module-surface"]);
}

#[test]
fn route_khong_co_tai_lieu_trong_module_bi_bao() {
    for line in [
        "        .route(\"/export\", get(export))",
        "let router = OpenApiRouter::new().route(\"/x\", post(create));",
        "    .route_service(\"/files\", files)",
        "    .nest_service(\"/static\", files)",
        "    .fallback(not_found)",
    ] {
        assert_eq!(rules(&check("src/routes.rs", line)), ["module-routes"], "{line}");
    }
}

#[test]
fn route_dang_ky_kem_tai_lieu_thi_duoc() {
    let text = "\
OpenApiRouter::new()
    .routes(routes!(list_notes, create_note))
    .routes(routes!(get_note))
    .nest(\"/drafts\", drafts::routes())
    .with_state(state)
// .route(\"/x\", get(x)) trong chú thích thì không sao
";
    assert_eq!(check("src/routes.rs", text), []);
}

#[test]
fn dung_module_khac_qua_api_thi_duoc() {
    let text = "\
use autoxide_audit::api::AuditLog;
use autoxide_audit::api::{AuditLog, Entry};
use autoxide_audit::api;
fn f(log: &dyn autoxide_audit::api::AuditLog) {}
// Chú thích nhắc tới autoxide_audit::service thì không sao.
use autoxide_audit_extra::anything;
use my_autoxide_audit::anything;
";
    assert_eq!(check("src/service.rs", text), []);
}

#[test]
fn dung_phan_ben_trong_cua_module_khac_bi_bao() {
    for line in [
        "use autoxide_audit::service::write;",
        "use autoxide_audit::entity::audit_entry::Entity;",
        "use autoxide_audit::{api::AuditLog, module};",
        "use autoxide_audit::module;",
        "use autoxide_audit::apiary::x;",
        "use autoxide_audit as audit;",
        "use autoxide_audit;",
        "let m = autoxide_audit::module();",
        // Hợp lệ đứng trước không che được vi phạm đứng sau trên cùng dòng.
        "f(autoxide_audit::api::X, autoxide_audit::service::Y);",
    ] {
        assert_eq!(rules(&check("src/service.rs", line)), ["module-import"], "{line}");
    }
}

#[test]
fn api_tu_dung_duoc_thi_khong_vi_pham() {
    let text = "\
use crate::api::types::UserId;
use crate::api::{self, types};
use autoxide_kernel::Error;

pub trait Users {
    fn find(&self, id: UserId) -> Option<crate::api::types::User>;
}
";
    assert_eq!(check("src/api.rs", text), []);
    assert_eq!(check("src/api/users.rs", text), []);
}

#[test]
fn api_keo_phan_ben_trong_ra_ngoai_bi_bao() {
    for line in [
        "pub use crate::entity::user::Model as User;",
        "use crate::service::Service;",
        "pub type Row = crate::entity::user::Model;",
        "use crate::{api::types, entity};",
        "use crate::apis::x;",
    ] {
        assert_eq!(rules(&check("src/api.rs", line)), ["api-self-contained"], "{line}");
        assert_eq!(rules(&check("src/api/users.rs", line)), ["api-self-contained"], "{line}");
    }
}

#[test]
fn ngoai_api_thi_duoc_dung_crate_tu_do() {
    assert_eq!(check("src/service.rs", "use crate::entity::user;\n"), []);
    // Tên file chỉ bắt đầu bằng "api" không phải là hợp đồng.
    assert_eq!(check("src/api_keys.rs", "use crate::entity::api_key;\n"), []);
}

#[test]
fn vi_pham_in_ra_co_ten_luat_va_vi_tri() {
    let violations = check("src/lib.rs", "pub mod entity;\n");
    assert!(
        violations[0]
            .to_string()
            .starts_with("[module-surface] modules/auth/src/lib.rs:1: a module crate may only")
    );
}

// --- đọc từ đĩa ---

#[test]
fn kiem_workspace_that_tren_dia() {
    // Dựng một workspace nhỏ trong thư mục tạm: một module đúng, một module sai.
    let root = std::env::temp_dir().join(format!("autoxide-xtask-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("modules/auth/Cargo.toml", GOOD_MANIFEST);
    write("modules/auth/src/lib.rs", "pub mod api;\nmod service;\n");
    write("modules/auth/src/api.rs", "pub trait Users {}\n");
    write("modules/auth/src/service.rs", "use autoxide_audit::api::AuditLog;\n");
    write("modules/audit/Cargo.toml", "[package]\nname = \"autoxide-audit\"\n");
    write("modules/audit/src/lib.rs", "pub mod api;\npub mod entity;\n");
    write("modules/audit/src/api/mod.rs", "pub use crate::entity::Row;\n");
    write(
        "modules/audit/src/entity.rs",
        "#![allow(clippy::unwrap_used)]\nuse autoxide_auth::service::Service;\n",
    );
    write("modules/audit/src/notes.txt", "pub mod ignored;\n");

    let workspace = Workspace {
        root: root.clone(),
        packages: vec![
            package("autoxide-audit", "modules/audit", &[]),
            package("autoxide-auth", "modules/auth", &[]),
        ],
    };
    let violations = check_workspace(&workspace).unwrap();
    fs::remove_dir_all(&root).unwrap();

    let found: Vec<(&str, &str)> =
        violations.iter().map(|violation| (violation.rule, violation.location.as_str())).collect();
    assert_eq!(
        found,
        [
            ("lints", "modules/audit/Cargo.toml"),
            ("lint-allow", "modules/audit/src/entity.rs:1"),
            ("api-self-contained", "modules/audit/src/api/mod.rs:1"),
            ("module-import", "modules/audit/src/entity.rs:2"),
            ("module-surface", "modules/audit/src/lib.rs:2"),
        ]
    );
}

#[test]
fn thieu_file_la_loi_chu_khong_phai_vi_pham() {
    let workspace = Workspace {
        root: "/nonexistent-autoxide-root".into(),
        packages: vec![package("autoxide-kernel", "crates/kernel", &[])],
    };
    assert!(check_workspace(&workspace).unwrap_err().contains("cannot read"));
}

#[test]
fn testkit_tuy_chon_chi_qua_bench_seed() {
    let ok = "[features]\nbench-seed = [\"dep:autoxide-testkit\"]\n\n[dependencies]\n";
    let other = "[features]\nbench-seed = []\nextra = [\"dep:autoxide-testkit\"]\n";
    let both = "[features]\nbench-seed = [\"dep:autoxide-testkit\"]\nx = [\n  \"autoxide-testkit/unstable\",\n]\n";
    assert!(only_bench_seed_enables(ok, "autoxide-testkit"));
    assert!(!only_bench_seed_enables(other, "autoxide-testkit"));
    assert!(!only_bench_seed_enables(both, "autoxide-testkit"));
    assert!(!only_bench_seed_enables("[features]\nbench-seed = []\n", "autoxide-testkit"));
}
