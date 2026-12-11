//! Phần ổn định của kernel / testkit / `autoxide` không nhắc tới module, và hệ quả: gate nhanh bỏ được
//! `stable-signatures` khi thay đổi chỉ chạm module (hay crate ngoài cây phụ thuộc của ba crate đó).
//!
//! Vì sao chắc chắn: rustdoc JSON của một crate chỉ phụ thuộc mã của nó và chữ ký của item ở crate khác mà phần công
//! khai của nó nhắc tới. Kernel và testkit không phụ thuộc module nào; `autoxide` phụ thuộc mọi module nhưng luật
//! [`check_modules`] (chạy mỗi lần bước này chạy) chặn mọi item đi tới được hay kiểu trong chữ ký thuộc crate module.
//! Muốn phần ổn định nhắc tới module thì phải sửa mã của chính ba crate đó — mà khi ấy bước này chạy và luật đỏ.

use std::collections::{BTreeSet, HashSet};

use serde_json::Value;

use super::{Doc, references};
use crate::affected::{Affected, touched};
use crate::boundaries::Violation;
use crate::workspace::{DepKind, Workspace};

/// Tên crate (dạng `snake_case` của rustdoc) của mọi module trong `modules/`.
pub fn module_crates(workspace: &Workspace) -> HashSet<String> {
    workspace
        .packages
        .iter()
        .filter(|package| package.dir.starts_with("modules/"))
        .map(|package| package.name.replace('-', "_"))
        .collect()
}

/// Item đi tới được bằng đường công khai, hay kiểu nhắc trong chữ ký của chúng, thuộc một crate module.
pub fn check_modules(json: &Value, modules: &HashSet<String>) -> Result<Vec<Violation>, String> {
    let doc = Doc::new(json)?;
    let reachable = doc.reachable();
    let module_of = |id: &str| {
        let path = doc.declared_path(id)?;
        let krate = path.split("::").next()?;
        modules.contains(krate).then_some(path)
    };
    // (vị trí, tên item, đường của module).
    let mut found_at: BTreeSet<(String, String, String)> = BTreeSet::new();
    // `pub use` trỏ tới item của module.
    for item in doc.index.values() {
        let target = item.get("inner").and_then(|inner| inner.get("use")).and_then(|u| u.get("id"));
        if let Some(path) = target.and_then(super::id_of).and_then(|id| module_of(&id)) {
            // Tên của dòng `use` (`as audit_module`) nằm trong `inner.use.name`, không ở `name`.
            let name = item
                .pointer("/inner/use/name")
                .and_then(Value::as_str)
                .map_or_else(|| doc.name(item), str::to_owned);
            found_at.insert((super::location(item), name, path));
        }
    }
    // Kiểu của module trong chữ ký của item đi tới được.
    for id in reachable.checked.iter().chain(&reachable.trait_impls) {
        let Some(item) = doc.index.get(id) else { continue };
        let mut found = BTreeSet::new();
        references(item.get("inner").unwrap_or(&Value::Null), &mut found);
        for reference in found {
            if let Some(path) = module_of(&reference.id) {
                found_at.insert((super::location(item), doc.name(item), path));
            }
        }
    }
    // Còn item của module đi tới được bằng đường khác (lưới cuối): báo ở gốc crate.
    let reported: HashSet<String> = found_at.iter().map(|(_, _, path)| path.clone()).collect();
    if let Some(root) = doc.index.get(&doc.root) {
        for path in reachable.ids.iter().filter_map(|id| module_of(id)) {
            if !reported.contains(&path) {
                found_at.insert((super::location(root), doc.name(root), path));
            }
        }
    }
    let violations = found_at
        .into_iter()
        .map(|(location, name, path)| Violation {
            rule: "stable-signatures-module",
            location,
            message: format!(
                "`{name}` exposes `{path}` of a module crate; the stable surface of the kernel, the test kit and \
                 `autoxide` must not name module items (the quick gate relies on it to skip this step when only \
                 modules change)"
            ),
        })
        .collect();
    Ok(violations)
}

/// Crate mà đổi thì kết quả của `stable-signatures` có thể đổi: kernel, testkit, `autoxide`, xtask (chính bộ kiểm và
/// danh sách của nó) cùng mọi crate trong workspace chúng phụ thuộc (thường và build; rustdoc `--lib` không dùng
/// dev-dependency), trừ module (xem đầu file).
pub fn inputs(workspace: &Workspace) -> BTreeSet<String> {
    let mut set: BTreeSet<String> = ["autoxide-kernel", "autoxide-testkit", "autoxide", "xtask"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    loop {
        // Gom crate mới ra danh sách riêng rồi mới thêm: Rust không cho vừa duyệt `set` vừa sửa nó.
        let mut added = Vec::new();
        for package in workspace.packages.iter().filter(|package| set.contains(&package.name)) {
            for dep in package.deps.iter().filter(|dep| dep.kind != DepKind::Dev) {
                let member = workspace.packages.iter().find(|other| other.name == dep.name);
                if member.is_some_and(|member| !member.dir.starts_with("modules/"))
                    && !set.contains(&dep.name)
                {
                    added.push(dep.name.clone());
                }
            }
        }
        if added.is_empty() {
            return set;
        }
        set.extend(added);
    }
}

/// Gate nhanh có cần chạy `stable-signatures` cho các file `changed` không, kèm lý do cho người đọc.
pub fn needed(workspace: &Workspace, changed: &[String]) -> (bool, String) {
    // Chỉ thứ được biên dịch vào crate (mã, `include_str!`); test đọc file lúc chạy không đổi rustdoc.
    let crates = match touched(workspace, changed, false) {
        Affected::All => return (true, "shared build files changed".to_owned()),
        Affected::Crates(crates) => crates,
    };
    let inputs = inputs(workspace);
    let hits: Vec<&String> = crates.iter().filter(|name| inputs.contains(*name)).collect();
    if !hits.is_empty() {
        let hits: Vec<&str> = hits.iter().map(|name| name.as_str()).collect();
        return (true, format!("{} changed", hits.join(", ")));
    }
    let changed: Vec<&str> = crates.iter().map(String::as_str).collect();
    (
        false,
        format!(
            "only {} changed: modules, or crates outside the dependency tree of the kernel, the test kit and \
             `autoxide`, which their stable surface never names",
            if changed.is_empty() {
                "files outside every crate".to_owned()
            } else {
                changed.join(", ")
            }
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Dep, Package, Role};

    fn package(name: &str, dir: &str, deps: &[(&str, DepKind)]) -> Package {
        Package {
            name: name.to_owned(),
            license: None,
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

    /// macros ← kernel ← testkit; kernel ← notes ← autoxide → host; cli ← xtask; tool đứng riêng.
    fn workspace() -> Workspace {
        use DepKind::{Dev, Normal};
        Workspace {
            root: "/repo".into(),
            packages: vec![
                package("autoxide-macros", "crates/macros", &[]),
                package("autoxide-kernel", "crates/kernel", &[("autoxide-macros", Normal)]),
                package("autoxide-testkit", "crates/testkit", &[("autoxide-kernel", Normal)]),
                package(
                    "autoxide-notes",
                    "modules/notes",
                    &[("autoxide-kernel", Normal), ("autoxide-testkit", Dev)],
                ),
                package("autoxide-host", "crates/host", &[("autoxide-kernel", Normal)]),
                package(
                    "autoxide",
                    "crates/app",
                    &[("autoxide-notes", Normal), ("autoxide-host", Normal)],
                ),
                package("autoxide-cli", "crates/cli", &[]),
                package("xtask", "xtask", &[("autoxide-cli", Normal)]),
                package("tool", "tools/tool", &[("autoxide-notes", Dev)]),
            ],
        }
    }

    fn needed_for(files: &[&str]) -> bool {
        let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
        needed(&workspace(), &files).0
    }

    #[test]
    fn chi_sua_module_thi_bo() {
        // `crates/cli/src/template.rs` có TEST đọc `modules/` lúc chạy: không làm đổi rustdoc của cli.
        assert!(!needed_for(&["modules/notes/src/lib.rs"]));
        assert!(!needed_for(&[
            "modules/notes/src/lib.rs",
            "tools/tool/src/main.rs",
            "docs/DEPLOY.md"
        ]));
        assert!(!needed_for(&[]));
    }

    #[test]
    fn sua_cay_phu_thuoc_cua_kernel_testkit_autoxide_hay_bo_kiem_thi_chay() {
        for file in [
            "crates/kernel/src/lib.rs",
            "crates/kernel/src/unstable.rs",
            "crates/macros/src/lib.rs",
            "crates/testkit/src/app.rs",
            "crates/app/src/lib.rs",
            "crates/host/src/lib.rs",
            "crates/cli/wrapped-libraries.txt",
            "xtask/stable-surface.txt",
            "xtask/src/stable_signatures.rs",
            "Cargo.lock",
            "Cargo.toml",
        ] {
            assert!(needed_for(&["modules/notes/src/lib.rs", file]), "{file}");
        }
    }

    #[test]
    fn dau_vao_khong_gom_module_va_dev_dependency() {
        let inputs = inputs(&workspace());
        assert!(inputs.contains("autoxide-macros") && inputs.contains("autoxide-host"));
        assert!(inputs.contains("autoxide-cli"));
        assert!(!inputs.contains("autoxide-notes") && !inputs.contains("tool"));
    }

    /// Repo thật: module trong `modules/` không nằm trong đầu vào, kernel thì có.
    #[test]
    fn repo_that() {
        let workspace = crate::workspace::load().unwrap();
        let inputs = inputs(&workspace);
        assert!(inputs.contains("autoxide-kernel") && inputs.contains("autoxide-macros"));
        let modules = module_crates(&workspace);
        assert!(modules.contains("autoxide_notes"), "{modules:?}");
        assert!(inputs.iter().all(|name| !modules.contains(&name.replace('-', "_"))), "{inputs:?}");
    }
}
