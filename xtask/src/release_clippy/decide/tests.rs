//! Test của quyết định: workspace giả (kernel có feature `testing` chỉ lần workspace bật, module `notes`, binary,
//! crate proc-macro), mã nguồn giữ trong bộ nhớ.

use std::collections::BTreeMap;

use super::*;
use crate::workspace::{Dep, DepKind, Package, Role};

fn package(name: &str, dir: &str, deps: &[&str]) -> Package {
    Package {
        name: name.to_owned(),
        license: None,
        dir: dir.to_owned(),
        role: Role::from_dir(dir),
        deps: deps
            .iter()
            .map(|dep| Dep {
                name: (*dep).to_owned(),
                kind: DepKind::Normal,
                optional: false,
                features: Vec::new(),
            })
            .collect(),
    }
}

fn workspace() -> Workspace {
    Workspace {
        root: "/repo".into(),
        packages: vec![
            package("autoxide-macros", "crates/macros", &[]),
            package("autoxide-kernel", "crates/kernel", &["autoxide-macros"]),
            package("autoxide-auth", "modules/auth", &["autoxide-kernel"]),
            package("autoxide", "crates/app", &["autoxide-auth", "autoxide-kernel"]),
            package("xtask", "xtask", &[]),
        ],
    }
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn crates() -> Vec<Crate> {
    let member = |name: &str, dir: &str| Crate {
        name: name.to_owned(),
        dir: dir.to_owned(),
        release: vec![BTreeSet::new()],
        workspace: vec![BTreeSet::new()],
        ..Crate::default()
    };
    let mut kernel = member("autoxide-kernel", "crates/kernel");
    kernel.release = vec![set(&["unstable"])];
    kernel.workspace = vec![set(&["unstable", "testing"])];
    kernel.differing = set(&["testing"]);
    let mut macros = member("autoxide-macros", "crates/macros");
    macros.proc_macro = true;
    vec![kernel, macros, member("autoxide-auth", "modules/auth"), member("autoxide", "crates/app")]
}

const KERNEL_LIB: &str = "\
pub mod helpers;
#[cfg(feature = \"testing\")]
pub mod testing;
#[cfg(test)]
mod lib_tests;
";

const HELPERS: &str = "\
/// Shared by every caller.
pub fn shared() -> u8 {
    // one
    1
}

#[cfg(feature = \"testing\")]
pub fn audit() -> u8 {
    shared()
}

#[cfg(not(feature = \"testing\"))]
pub fn quiet() -> u8 {
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn works() {
        assert_eq!(super::shared(), 1);
    }
}
";

const AUTH: &str = "pub fn count() -> u8 {\n    autoxide_kernel::helpers::shared()\n}\n";

/// Mã ở mốc.
fn base() -> BTreeMap<String, String> {
    [
        ("crates/kernel/src/lib.rs", KERNEL_LIB),
        ("crates/kernel/src/helpers.rs", HELPERS),
        ("crates/kernel/src/testing.rs", "pub fn all_tenants() -> u8 {\n    1\n}\n"),
        ("crates/kernel/src/lib_tests.rs", "#[test]\nfn a() {}\n"),
        ("crates/macros/src/lib.rs", "pub fn x() {}\n"),
        ("modules/auth/src/lib.rs", AUTH),
        ("crates/app/src/main.rs", "fn main() {}\n"),
    ]
    .into_iter()
    .map(|(file, text)| (file.to_owned(), text.to_owned()))
    .collect()
}

struct Memory {
    base: BTreeMap<String, String>,
    current: BTreeMap<String, String>,
}

impl Sources for Memory {
    fn files(&self, krate: &Crate) -> Vec<String> {
        let prefix = format!("{}/", krate.dir);
        self.current
            .keys()
            .filter(|file| file.ends_with(".rs") && file.starts_with(&prefix))
            .filter(|file| !TEST_DIRS.iter().any(|dir| file[prefix.len()..].starts_with(dir)))
            .cloned()
            .collect()
    }

    fn read(&self, path: &str) -> Option<String> {
        self.current.get(path).cloned()
    }

    fn base(&self, path: &str) -> Option<String> {
        self.base.get(path).cloned()
    }
}

/// Quyết định khi các file `edits` (đường dẫn → nội dung mới; rỗng: xoá) đổi so với [`base`].
fn decide_with(edits: &[(&str, &str)]) -> (bool, String) {
    let mut current = base();
    for (file, text) in edits {
        if text.is_empty() {
            current.remove(*file);
        } else {
            current.insert((*file).to_owned(), (*text).to_owned());
        }
    }
    let changed: Vec<String> = edits.iter().map(|(file, _)| (*file).to_owned()).collect();
    needed(&workspace(), &changed, &crates(), &Memory { base: base(), current })
}

fn skipped(edits: &[(&str, &str)]) -> String {
    let (needed, reason) = decide_with(edits);
    assert!(!needed, "{reason}");
    reason
}

fn run(edits: &[(&str, &str)], why: &str) {
    let (needed, reason) = decide_with(edits);
    assert!(needed, "expected a run: {reason}");
    assert!(reason.contains(why), "{reason}");
}

#[test]
fn chi_comment_hay_khoang_trang_thi_bo() {
    let comment = HELPERS.replace("    // one\n", "    // one, two\n    // đo gate nhanh\n\n");
    let reason = skipped(&[("crates/kernel/src/helpers.rs", &comment)]);
    assert!(
        reason.contains("crates/kernel/src/helpers.rs") && reason.contains("comments"),
        "{reason}"
    );
    skipped(&[("modules/auth/src/lib.rs", &format!("// auth\n{AUTH}"))]);
}

#[test]
fn doi_ma_ban_binary_bien_dich_hay_tai_lieu_thi_chay() {
    run(
        &[("crates/kernel/src/helpers.rs", &HELPERS.replace("    1\n}", "    2\n}"))],
        "line 4 changes code",
    );
    // Tên item của crate khác lần được qua đường đi không lộ tên (bí danh, kiểu trả về…): mọi đổi mã đều chạy.
    run(&[("modules/auth/src/lib.rs", &AUTH.replace("shared()", "shared() + 1"))], "changes code");
    run(
        &[("crates/kernel/src/helpers.rs", &HELPERS.replace("/// Shared", "/// Used"))],
        "line 1 changes code",
    );
    // Mã chỉ bản binary có (`cfg(not(…))`): dù chỉ comment.
    run(
        &[("crates/kernel/src/helpers.rs", &HELPERS.replace("    0\n", "    // zero\n    0\n"))],
        "see differently",
    );
}

#[test]
fn sua_ma_ban_binary_khong_bien_dich_thi_bo() {
    // Mã chỉ lần workspace thấy (`testing`), mã test, file của mô-đun test / `testing`, thư mục test, dữ liệu.
    let gated = HELPERS.replace(
        "pub fn audit() -> u8 {\n    shared()",
        "pub fn audit() -> u8 {\n    shared() + 1",
    );
    skipped(&[("crates/kernel/src/helpers.rs", &gated)]);
    let test = HELPERS.replace(
        "assert_eq!(super::shared(), 1);",
        "assert_eq!(super::shared(), 1);\n        let _ = 2;",
    );
    skipped(&[("crates/kernel/src/helpers.rs", &test)]);
    let reason = skipped(&[
        ("crates/kernel/src/testing.rs", "pub fn all_tenants() -> u8 {\n    2\n}\n"),
        ("crates/kernel/src/lib_tests.rs", "#[test]\nfn b() {}\n"),
        ("modules/auth/tests/integration/main.rs", "fn x() {}\n"),
        ("modules/auth/locales/vi.json", "{}\n"),
        ("xtask/src/main.rs", "fn main() {}\n"),
    ]);
    assert!(reason.contains("no Rust file of the binary build changed"), "{reason}");
    // Thêm mô-đun test mới cùng file của nó.
    skipped(&[
        ("crates/kernel/src/lib.rs", &format!("{KERNEL_LIB}#[cfg(test)]\nmod more_tests;\n")),
        ("crates/kernel/src/more_tests.rs", "#[test]\nfn c() {}\n"),
    ]);
}

#[test]
fn dua_ma_vao_ra_vung_hay_file_moi_co_ma_thi_chay() {
    // `shared` thành mã test: các dòng của nó đổi trạng thái.
    run(
        &[(
            "crates/kernel/src/helpers.rs",
            &HELPERS.replace("pub fn shared", "#[cfg(test)]\npub fn shared"),
        )],
        "changes code",
    );
    // Bỏ `#[cfg(test)]` trước `mod lib_tests;`: file đó vào bản binary.
    run(&[("crates/kernel/src/lib.rs", &KERNEL_LIB.replace("#[cfg(test)]\n", ""))], "changes code");
    run(
        &[
            ("crates/kernel/src/lib.rs", &format!("{KERNEL_LIB}mod extra;\n")),
            ("crates/kernel/src/extra.rs", "pub fn extra() -> u8 {\n    2\n}\n"),
        ],
        "changes code",
    );
    run(&[("crates/kernel/src/helpers.rs", "")], "changes code");
}

#[test]
fn file_dung_chung_proc_macro_build_script_manifest_va_path_ra_ngoai_thi_chay() {
    run(&[("Cargo.lock", "x")], "shared build files");
    run(&[("crates/macros/src/lib.rs", "pub fn y() {}\n")], "proc-macro crate");
    run(&[("crates/kernel/build.rs", "fn main() {}\n")], "build file");
    run(&[("modules/auth/Cargo.toml", "[package]\n")], "build file");
    let path_up = format!("{AUTH}#[cfg(test)]\n#[path = \"../tests/shared.rs\"]\nmod shared;\n");
    run(
        &[("modules/auth/src/lib.rs", &path_up), ("modules/auth/tests/shared.rs", "fn s() {}\n")],
        "may be pulled into",
    );
}

#[test]
fn vung_vang_khong_tran_sang_ma_ke_ben() {
    // Câu lệnh sau `#[cfg(feature = "testing")] if … {}`, nhánh `match` sau nhánh vắng, mã cùng dòng với câu lệnh vắng.
    let base_text = "pub fn read(x: u8) -> u8 {\n    #[cfg(feature = \"testing\")]\n    if x > 1 {\n        return 2;\n    }\n    x\n}\n\
                     pub fn arm(x: u8) -> u8 {\n    match x {\n        #[cfg(feature = \"testing\")]\n        0 => { 7 }\n        n => n + 1,\n    }\n}\n\
                     pub fn line() -> u8 {\n    let y = 1; #[cfg(test)] let _z = 2;\n    y\n}\n";
    let file = "crates/kernel/src/extra.rs";
    let lib = format!("{KERNEL_LIB}pub mod extra;\n");
    let mut base_map = base();
    base_map.insert("crates/kernel/src/lib.rs".to_owned(), lib.clone());
    base_map.insert(file.to_owned(), base_text.to_owned());
    for (from, to) in
        [("    x\n}", "    x + 1\n}"), ("n => n + 1", "n => n + 2"), ("let y = 1;", "let y = 2;")]
    {
        let mut current = base_map.clone();
        current.insert(file.to_owned(), base_text.replacen(from, to, 1));
        let (needed, reason) = needed(
            &workspace(),
            &[file.to_owned()],
            &crates(),
            &Memory { base: base_map.clone(), current },
        );
        assert!(needed && reason.contains("changes code"), "{from}: {reason}");
    }
}

#[test]
fn file_ma_mot_mod_thuong_cung_tro_toi_khong_bao_gio_vang() {
    let lib =
        format!("{AUTH}#[cfg(test)]\nmod probe;\n#[path = \"probe.rs\"]\npub mod probe_real;\n");
    let mut base_map = base();
    base_map.insert("modules/auth/src/lib.rs".to_owned(), lib);
    base_map.insert(
        "modules/auth/src/probe.rs".to_owned(),
        "pub fn p() -> u8 {\n    1\n}\n".to_owned(),
    );
    let mut current = base_map.clone();
    current.insert(
        "modules/auth/src/probe.rs".to_owned(),
        "pub fn p() -> u8 {\n    2\n}\n".to_owned(),
    );
    let changed = ["modules/auth/src/probe.rs".to_owned()];
    let (needed, reason) =
        needed(&workspace(), &changed, &crates(), &Memory { base: base_map, current });
    assert!(needed && reason.contains("changes code"), "{reason}");
}

#[test]
fn clippy_toml_comment_khoi_va_du_lieu_cua_crate_co_feature_khac_thi_chay() {
    run(&[("crates/kernel/clippy.toml", "x = 1\n")], "clippy configuration");
    run(&[("crates/kernel/locales/vi.json", "{}\n")], "data of autoxide-kernel");
    let block =
        HELPERS.replace("/// Shared by every caller.", "/**\n// Shared by every caller.\n*/");
    let mut base_map = base();
    base_map.insert("crates/kernel/src/helpers.rs".to_owned(), block.clone());
    let mut current = base_map.clone();
    current.insert(
        "crates/kernel/src/helpers.rs".to_owned(),
        block.replace("// Shared by", "// Used by"),
    );
    let changed = ["crates/kernel/src/helpers.rs".to_owned()];
    let (needed, reason) =
        needed(&workspace(), &changed, &crates(), &Memory { base: base_map, current });
    assert!(needed && reason.contains("changes code"), "{reason}");
}
