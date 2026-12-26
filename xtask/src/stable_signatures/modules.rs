//! Phần ổn định của kernel / testkit / `autoxide` / `autoxide-files` / `autoxide-notifications` / `autoxide-address` không nhắc tới module (khác chính nó), và hệ quả:
//! gate nhanh bỏ được `stable-signatures` khi thay đổi chỉ chạm module khác hai module đó (hay crate ngoài cây phụ thuộc
//! của các crate trên). Module mà `api` là hợp đồng ([`super::CONTRACT_MODULES`]) nằm trong [`inputs`] như kernel.
//!
//! Vì sao chắc chắn: rustdoc JSON của một crate chỉ phụ thuộc mã của nó và chữ ký của item ở crate khác mà phần công
//! khai của nó nhắc tới. Kernel và testkit không phụ thuộc module nào; `autoxide` phụ thuộc mọi module nhưng luật
//! [`check_modules`] (chạy mỗi lần bước này chạy) chặn mọi item đi tới được hay kiểu trong chữ ký thuộc crate module.
//! Muốn phần ổn định nhắc tới module khác thì phải sửa mã của chính các crate đó — mà khi ấy bước này chạy và luật đỏ.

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
                "`{name}` exposes `{path}` of a module crate; the stable surface of the kernel, the test kit, \
                 `autoxide` and the contract modules must not name items of another module (the quick gate relies on \
                 it to skip this step when only other modules change)"
            ),
        })
        .collect();
    Ok(violations)
}

/// Crate mà đổi thì kết quả của `stable-signatures` có thể đổi: kernel, testkit, `autoxide`, module hợp đồng, xtask
/// (chính bộ kiểm và danh sách của nó) cùng mọi crate trong workspace chúng phụ thuộc (thường và build; rustdoc `--lib`
/// không dùng dev-dependency), trừ module khác (xem đầu file).
pub fn inputs(workspace: &Workspace) -> BTreeSet<String> {
    let mut set: BTreeSet<String> = ["autoxide-kernel", "autoxide-testkit", "autoxide", "xtask"]
        .into_iter()
        .chain(super::CONTRACT_MODULES)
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

/// Crate mà gate nhanh chấp nhận "chỉ đổi thân hàm" (xem [`super::skeleton`]): crate có phần ổn định và binary
/// (cộng [`super::CONTRACT_MODULES`]).
/// Crate khác trong [`inputs`] luôn chạy: proc-macro (`autoxide-macros` — đổi thân hàm là đổi code nó sinh ra), xtask
/// và crate nó dùng (chính bộ kiểm và danh sách của nó), crate mới chưa ai xét.
const BODY_ONLY_CRATES: [&str; 4] =
    ["autoxide-kernel", "autoxide-testkit", "autoxide", "autoxide-host"];

/// File gốc của crate hay mô-đun: chứa `mod`, `pub use`, thuộc tính cấp crate — luôn chạy, không xét khung.
const ROOT_FILES: [&str; 4] = ["lib.rs", "mod.rs", "main.rs", "build.rs"];

/// Gate nhanh có cần chạy `stable-signatures` cho các file `changed` không, kèm lý do cho người đọc. `sources(file)`
/// trả (bản ở mốc, bản hiện tại) của file; `None` khi một bên không có (file mới, bị xoá) — khi đó chạy.
///
/// Bỏ khi mọi file đổi hoặc nằm ngoài [`inputs`] (module, crate ngoài cây phụ thuộc — xem đầu file), hoặc là file
/// `.rs` thường của [`BODY_ONLY_CRATES`] mà chỉ đổi thân hàm / comment ([`super::skeleton::same_skeleton`]). Mọi
/// trường hợp khác chạy: thà chạy thừa còn hơn bỏ sót (CI vẫn luôn chạy bước này).
pub fn needed(
    workspace: &Workspace,
    changed: &[String],
    sources: &dyn Fn(&str) -> Option<(String, String)>,
) -> (bool, String) {
    // Chỉ thứ được biên dịch vào crate (mã, `include_str!`); test đọc file lúc chạy không đổi rustdoc.
    let crates = match touched(workspace, changed, false) {
        Affected::All => return (true, "shared build files changed".to_owned()),
        Affected::Crates(crates) => crates,
    };
    let inputs = inputs(workspace);
    if crates.iter().any(|name| inputs.contains(name)) {
        let mut body_only = Vec::new();
        for file in changed {
            let hits: BTreeSet<String> = match touched(workspace, std::slice::from_ref(file), false)
            {
                Affected::All => return (true, format!("{file}: shared build file changed")),
                Affected::Crates(hit) => {
                    hit.into_iter().filter(|name| inputs.contains(name)).collect()
                }
            };
            if hits.is_empty() {
                continue;
            }
            if let Err(why) = only_bodies(workspace, file, &hits, sources) {
                return (true, format!("{file}: {why}"));
            }
            body_only.push(file.as_str());
        }
        return (
            false,
            format!(
                "only function bodies or comments changed in {} (the stable surface reads signatures only; \
                 CI still runs this step)",
                body_only.join(", ")
            ),
        );
    }
    let changed: Vec<&str> = crates.iter().map(String::as_str).collect();
    (
        false,
        format!(
            "only {} changed: modules other than the contract ones, or crates outside the dependency tree of the \
             kernel, the test kit, `autoxide` and the contract modules, which their stable surface never names",
            if changed.is_empty() {
                "files outside every crate".to_owned()
            } else {
                changed.join(", ")
            }
        ),
    )
}

/// `Ok` khi `file` (chạm các crate đầu vào `hits`) chỉ đổi thân hàm hay comment; `Err(lý do phải chạy)`.
fn only_bodies(
    workspace: &Workspace,
    file: &str,
    hits: &BTreeSet<String>,
    sources: &dyn Fn(&str) -> Option<(String, String)>,
) -> Result<(), String> {
    let [owner] = hits.iter().collect::<Vec<_>>()[..] else {
        return Err(format!("compiled into several crates ({})", join(hits)));
    };
    let package = workspace.packages.iter().find(|package| &package.name == owner);
    let inside = package.is_some_and(|package| file.starts_with(&format!("{}/", package.dir)));
    if !inside {
        return Err(format!("embedded by {owner}"));
    }
    if !BODY_ONLY_CRATES.contains(&owner.as_str())
        && !super::CONTRACT_MODULES.contains(&owner.as_str())
    {
        return Err(format!("{owner} changed"));
    }
    let name = file.rsplit('/').next().unwrap_or(file);
    if !name.ends_with(".rs") {
        return Err("not a Rust source file".to_owned());
    }
    if ROOT_FILES.contains(&name) || [super::UNSTABLE_FILE, super::HOST_FILE].contains(&file) {
        return Err("crate or module root (declares modules and re-exports)".to_owned());
    }
    let (old, new) = sources(file).ok_or("new, deleted or unreadable file")?;
    if !super::skeleton::same_skeleton(&old, &new) {
        return Err("more than function bodies or comments changed".to_owned());
    }
    Ok(())
}

fn join(names: &BTreeSet<String>) -> String {
    names.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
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

    /// macros ← kernel ← testkit; kernel ← notes ← autoxide → host; kernel ← files ← autoxide; files ← notifications; cli ← xtask; tool đứng
    /// riêng.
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
                package(
                    "autoxide-files",
                    "modules/files",
                    &[("autoxide-kernel", Normal), ("autoxide-testkit", Dev)],
                ),
                package(
                    "autoxide-notifications",
                    "modules/notifications",
                    &[("autoxide-kernel", Normal), ("autoxide-files", Normal)],
                ),
                package("autoxide-address", "modules/address", &[("autoxide-kernel", Normal)]),
                package("autoxide-host", "crates/host", &[("autoxide-kernel", Normal)]),
                package(
                    "autoxide",
                    "crates/app",
                    &[
                        ("autoxide-notes", Normal),
                        ("autoxide-files", Normal),
                        ("autoxide-host", Normal),
                    ],
                ),
                package("autoxide-cli", "crates/cli", &[]),
                package("xtask", "xtask", &[("autoxide-cli", Normal)]),
                package("tool", "tools/tool", &[("autoxide-notes", Dev)]),
            ],
        }
    }

    /// Không đọc được nội dung file nào (như file mới): chỉ phần chọn crate quyết định.
    fn needed_for(files: &[&str]) -> bool {
        needed_with(files, None).0
    }

    /// Mọi file có cùng cặp (bản ở mốc, bản hiện tại) `sources`.
    fn needed_with(files: &[&str], sources: Option<(&str, &str)>) -> (bool, String) {
        let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
        let read = |_: &str| sources.map(|(old, new)| (old.to_owned(), new.to_owned()));
        needed(&workspace(), &files, &read)
    }

    const OLD: &str = "pub fn f(x: u32) -> u32 {\n    x + 1\n}\n";
    const BODY: &str = "pub fn f(x: u32) -> u32 {\n    // sửa lỗi\n    x + 2\n}\n";
    const SIGNATURE: &str = "pub fn f(x: u64) -> u32 {\n    x + 1\n}\n";

    #[test]
    fn chi_doi_than_ham_trong_kernel_testkit_autoxide_host_thi_bo() {
        for file in [
            "crates/kernel/src/http/server.rs",
            "crates/kernel/src/db/find/page.rs",
            "crates/testkit/src/app.rs",
            "crates/app/src/commands/serve.rs",
            "crates/host/src/telemetry.rs",
        ] {
            let (needed, reason) =
                needed_with(&[file, "modules/notes/src/lib.rs", "docs/X.md"], Some((OLD, BODY)));
            assert!(!needed, "{file}: {reason}");
            assert!(reason.contains(file) && reason.contains("function bodies"), "{reason}");
        }
    }

    /// (file, nội dung ở mốc và hiện tại, mảnh lý do phải có).
    type Case = (&'static str, Option<(&'static str, &'static str)>, &'static str);

    #[test]
    fn doi_chu_ky_file_goc_crate_khac_hay_file_khong_phai_rust_thi_chay() {
        let cases: &[Case] = &[
            (
                "crates/kernel/src/http/server.rs",
                Some((OLD, SIGNATURE)),
                "more than function bodies",
            ),
            ("crates/kernel/src/http/server.rs", None, "new, deleted"),
            ("crates/kernel/src/lib.rs", Some((OLD, BODY)), "root"),
            ("crates/kernel/src/http/mod.rs", Some((OLD, BODY)), "root"),
            ("crates/app/src/main.rs", Some((OLD, BODY)), "root"),
            ("crates/kernel/build.rs", Some((OLD, BODY)), "root"),
            ("crates/kernel/src/unstable.rs", Some((OLD, BODY)), "root"),
            ("crates/kernel/src/host.rs", Some((OLD, BODY)), "root"),
            ("crates/kernel/Cargo.toml", Some((OLD, BODY)), "not a Rust source file"),
            ("crates/kernel/locales/vi.json", Some((OLD, BODY)), "not a Rust source file"),
            ("crates/macros/src/endpoint.rs", Some((OLD, BODY)), "autoxide-macros changed"),
            ("crates/cli/src/hints.rs", Some((OLD, BODY)), "autoxide-cli changed"),
            ("xtask/src/regen.rs", Some((OLD, BODY)), "xtask changed"),
            ("Cargo.lock", Some((OLD, BODY)), "shared build files"),
        ];
        for (file, sources, why) in cases {
            let (needed, reason) = needed_with(&["modules/notes/src/lib.rs", file], *sources);
            assert!(needed, "{file}: {reason}");
            assert!(reason.contains(why), "{file}: {reason}");
        }
        // Một file phải chạy là đủ, dù file khác chỉ đổi thân hàm.
        let (needed, _) =
            needed_with(&["crates/kernel/src/a.rs", "crates/kernel/src/lib.rs"], Some((OLD, BODY)));
        assert!(needed);
    }

    /// `autoxide-files`, `autoxide-notifications`, `autoxide-address` có `api` là hợp đồng: đổi chữ ký hay file gốc thì chạy, chỉ đổi thân hàm thì bỏ như kernel.
    #[test]
    fn module_hop_dong_la_dau_vao() {
        for file in [
            "modules/files/src/api.rs",
            "modules/files/src/public.rs",
            "modules/notifications/src/api/units.rs",
            "modules/address/src/api/testing.rs",
        ] {
            let (needed, reason) = needed_with(&[file], Some((OLD, SIGNATURE)));
            assert!(needed, "{file}: {reason}");
            let (needed, reason) = needed_with(&[file], Some((OLD, BODY)));
            assert!(!needed, "{file}: {reason}");
        }
        assert!(needed_with(&["modules/files/src/lib.rs"], Some((OLD, BODY))).0);
        assert!(needed_for(&["modules/files/Cargo.toml"]));
        assert!(!needed_for(&["modules/notes/src/lib.rs"]));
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
        assert!(inputs.contains("autoxide-files"));
    }

    /// Repo thật: module trong `modules/` không nằm trong đầu vào (trừ module hợp đồng), kernel thì có.
    #[test]
    fn repo_that() {
        let workspace = crate::workspace::load().unwrap();
        let inputs = inputs(&workspace);
        assert!(inputs.contains("autoxide-kernel") && inputs.contains("autoxide-macros"));
        let modules = module_crates(&workspace);
        assert!(modules.contains("autoxide_notes"), "{modules:?}");
        // Chỉ module có `api` là hợp đồng nằm trong đầu vào.
        let in_modules: Vec<&String> =
            inputs.iter().filter(|name| modules.contains(&name.replace('-', "_"))).collect();
        assert_eq!(in_modules, super::super::CONTRACT_MODULES, "{inputs:?}");
    }
}
