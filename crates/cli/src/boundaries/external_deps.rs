//! Luật `dependency` và `wrapped-libraries` cho module ở repo khác (`cargo autoxide check`): trước đây lệnh không
//! đọc `Cargo.toml` của module ngoài, nên khai thẳng crate nội bộ của core (`autoxide-host`, test kit ở
//! `[dependencies]`) hay driver database không bị báo.

use super::Violation;
use crate::workspace::{DepKind, Package, Role};

/// Luật `dependency` và `wrapped-libraries` cho MỘT module ngoài repo (`cargo autoxide check`): crate của core
/// được khai theo tên crate (không có trong workspace của người dùng), nên tra vai theo tên. Module ngoài
/// không có ngoại lệ `bench-seed`: testkit chỉ ở `[dev-dependencies]`.
pub fn check_external_dependencies(package: &Package) -> Vec<Violation> {
    let location = format!("{}/Cargo.toml", package.dir);
    let libraries = crate::library_layer::wrapped_libraries();
    let mut violations = Vec::new();
    for dep in &package.deps {
        if let Some(reason) = core_role(&dep.name)
            .and_then(|role| super::forbidden_dependency(package.role, role, dep.kind))
        {
            violations.push(Violation {
                rule: "dependency",
                location: location.clone(),
                message: format!("must not depend on `{}`: {reason}", dep.name),
            });
        }
        // Feature nội bộ của kernel bật qua `[workspace.dependencies]` không hiện trong `Cargo.toml` của crate (luật
        // `host-tier` đọc chữ ở đó): `cargo metadata` cho feature đã gộp.
        let internal = ["host", "testing", "permission-audit"];
        if dep.name == "autoxide-kernel" && dep.kind != DepKind::Dev {
            for feature in
                dep.features.iter().filter(|feature| internal.contains(&feature.as_str()))
            {
                violations.push(Violation {
                    rule: "host-tier",
                    location: location.clone(),
                    message: format!(
                        "turns on the kernel feature `{feature}` (also through `[workspace.dependencies]`): it opens \
                         what only the test kit or the binary may use"
                    ),
                });
            }
        }
        if dep.kind != DepKind::Dev && libraries.contains(&dep.name.as_str()) {
            violations.push(Violation {
                rule: "wrapped-libraries",
                location: location.clone(),
                message: format!(
                    "module depends on `{}`, which a module must not use directly: query through \
                     `autoxide_kernel::db`, declare endpoints with `autoxide_kernel::http`, and remove the \
                     dependency",
                    dep.name
                ),
            });
        }
    }
    violations
}

/// Vai của crate core theo tên crate (module ngoài khai theo tên, không theo thư mục).
fn core_role(name: &str) -> Option<Role> {
    match name {
        "autoxide-kernel" => Some(Role::Kernel),
        "autoxide-testkit" => Some(Role::Testkit),
        "autoxide" => Some(Role::App),
        "autoxide-host" => Some(Role::Host),
        "autoxide-macros" => Some(Role::Macros),
        "autoxide-features" => Some(Role::Features),
        "autoxide-cli" => Some(Role::Cli),
        "xtask" => Some(Role::Tool),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Dep;

    fn module(deps: &[(&str, DepKind)]) -> Package {
        Package {
            name: "acme-bookmarks".to_owned(),
            license: None,
            dir: "modules/bookmarks".to_owned(),
            role: Role::Module,
            deps: deps
                .iter()
                .map(|(name, kind)| Dep {
                    name: (*name).to_owned(),
                    kind: *kind,
                    optional: true,
                    features: Vec::new(),
                })
                .collect(),
        }
    }

    fn rules(deps: &[(&str, DepKind)]) -> Vec<(&'static str, String)> {
        check_external_dependencies(&module(deps))
            .into_iter()
            .map(|violation| (violation.rule, violation.message))
            .collect()
    }

    #[test]
    fn module_ngoai_khai_dung_thi_sach() {
        let clean = rules(&[
            ("autoxide-kernel", DepKind::Normal),
            ("serde", DepKind::Normal),
            ("autoxide-testkit", DepKind::Dev),
            ("autoxide-notes", DepKind::Normal),
        ]);
        assert!(clean.is_empty(), "{clean:?}");
    }

    #[test]
    fn crate_noi_bo_cua_core_va_driver_database_bi_bao() {
        for (name, kind, rule) in [
            ("autoxide-host", DepKind::Normal, "dependency"),
            ("autoxide-testkit", DepKind::Normal, "dependency"),
            ("autoxide", DepKind::Normal, "dependency"),
            ("autoxide-macros", DepKind::Normal, "dependency"),
            ("sea-orm", DepKind::Normal, "wrapped-libraries"),
            ("rusqlite", DepKind::Build, "wrapped-libraries"),
            ("tokio-postgres", DepKind::Normal, "wrapped-libraries"),
        ] {
            let found = rules(&[(name, kind)]);
            assert_eq!(found.len(), 1, "{name}: {found:?}");
            assert_eq!(found[0].0, rule, "{name}");
            assert!(found[0].1.contains(name), "{name}: {}", found[0].1);
        }
        // Thư viện bọc trong test được (test kit còn lộ vài kiểu của chúng).
        assert!(rules(&[("sqlx", DepKind::Dev)]).is_empty());
    }

    #[test]
    fn feature_noi_bo_cua_kernel_ke_thua_tu_workspace_cung_bi_bao() {
        let mut package = module(&[("autoxide-kernel", DepKind::Normal)]);
        package.deps[0].features = vec!["unstable".to_owned(), "testing".to_owned()];
        let found = check_external_dependencies(&package);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].rule, "host-tier");
        assert!(found[0].message.contains("`testing`"));
        package.deps[0].kind = DepKind::Dev;
        assert!(check_external_dependencies(&package).is_empty());
    }
}
