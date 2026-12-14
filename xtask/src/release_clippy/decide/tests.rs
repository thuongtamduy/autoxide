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
            package("autoxide-notes", "modules/notes", &["autoxide-kernel"]),
            package("autoxide-util", "crates/util", &[]),
            package("autoxide-address", "modules/address", &["autoxide-kernel", "autoxide-util"]),
            package(
                "autoxide",
                "crates/app",
                &["autoxide-notes", "autoxide-kernel", "autoxide-address"],
            ),
            package("xtask", "xtask", &[]),
        ],
    }
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn crates() -> Vec<Crate> {
    let member = |name: &str, dir: &str, users: &[&str]| Crate {
        name: name.to_owned(),
        dir: dir.to_owned(),
        member: true,
        release: vec![BTreeSet::new()],
        workspace: vec![BTreeSet::new()],
        users: set(users),
        ..Crate::default()
    };
    let mut kernel = member(
        "autoxide-kernel",
        "crates/kernel",
        &["autoxide-kernel", "autoxide-notes", "autoxide-address", "autoxide"],
    );
    kernel.release = vec![set(&["unstable"])];
    kernel.workspace = vec![set(&["unstable", "testing"])];
    kernel.differing = set(&["testing"]);
    let mut macros = member("autoxide-macros", "crates/macros", &["autoxide-macros"]);
    macros.proc_macro = true;
    // `address` có feature `testing` chỉ lần workspace bật, và dùng `util`.
    let mut address =
        member("autoxide-address", "modules/address", &["autoxide-address", "autoxide"]);
    address.release = vec![BTreeSet::new()];
    address.workspace = vec![set(&["testing"])];
    address.differing = set(&["testing"]);
    vec![
        kernel,
        macros,
        address,
        member("autoxide-util", "crates/util", &["autoxide-util", "autoxide-address", "autoxide"]),
        member("autoxide-notes", "modules/notes", &["autoxide-notes", "autoxide"]),
        member("autoxide", "crates/app", &["autoxide"]),
    ]
}

const KERNEL_LIB: &str = "\
pub mod tenancy;
mod helpers;
#[cfg(feature = \"testing\")]
pub mod testing;
#[cfg(test)]
mod lib_tests;
";

const TENANCY: &str = "\
pub struct TenantContext(u8);

impl TenantContext {
    #[autoxide_macros::unstable_pub(feature = \"testing\")]
    pub fn new(id: u8) -> Self {
        Self(id)
    }

    pub fn id(&self) -> u8 {
        self.0
    }
}

pub fn serve(limit: u32) -> u32 {
    let base = 1;
    base + limit
}
";

const HELPERS: &str = "\
pub(crate) fn shared() -> u8 {
    1
}

pub fn first() -> u8 {
    shared()
}

#[cfg(feature = \"testing\")]
pub fn audit() -> u8 {
    shared()
}

#[cfg(test)]
mod tests {
    #[test]
    fn works() {
        assert_eq!(super::first(), 1);
    }
}
";

const TESTING: &str = "\
pub fn all_tenants() -> u8 {
    crate::helpers::first()
}
";

const NOTES: &str = "\
use autoxide_kernel::tenancy::TenantContext;

pub fn count(context: &TenantContext) -> u8 {
    let items = Vec::<u8>::new();
    context.id() + items.len() as u8
}
";

/// Mã ở mốc: mọi file của các crate trên.
fn base() -> BTreeMap<String, String> {
    [
        ("crates/kernel/src/lib.rs", KERNEL_LIB),
        ("crates/kernel/src/tenancy.rs", TENANCY),
        ("crates/kernel/src/helpers.rs", HELPERS),
        ("crates/kernel/src/testing.rs", TESTING),
        ("crates/kernel/src/lib_tests.rs", "#[test]\nfn a() {}\n"),
        (
            "crates/macros/src/lib.rs",
            "#[proc_macro_attribute]\npub fn unstable_pub(a: T, b: T) -> T { b }\n",
        ),
        ("modules/notes/src/lib.rs", NOTES),
        ("crates/app/src/main.rs", "fn main() {}\n"),
        ("crates/util/src/lib.rs", "pub fn util() -> u8 {\n    1\n}\n"),
        ("modules/address/src/lib.rs", "#[cfg(not(feature = \"testing\"))]\npub fn only_release() -> u8 {\n    autoxide_util::util()\n}\n"),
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
fn comment_hay_than_ham_kernel_khong_cham_vung_feature_thi_bo() {
    let comment = TENANCY.replace("    let base = 1;", "    // đo gate nhanh\n    let base = 1;");
    let reason = skipped(&[("crates/kernel/src/tenancy.rs", &comment)]);
    assert!(
        reason.contains("crates/kernel/src/tenancy.rs") && reason.contains("feature testing"),
        "{reason}"
    );
    // Đổi mã kernel (crate có feature khác nhau): lint theo chỗ dùng trong kernel không lần được theo tên — chạy.
    let body = TENANCY.replace("base + limit", "base + limit * 2");
    run(&[("crates/kernel/src/tenancy.rs", &body)], "changes code of autoxide-kernel");
}

#[test]
fn module_dung_api_chung_thi_bo_dung_api_chi_testing_thi_chay() {
    // `Vec::new` không phải `TenantContext::new` (chỉ `pub` khi bật `testing`).
    let ordinary = NOTES.replace("items.len() as u8", "items.len() as u8 + 1");
    skipped(&[("modules/notes/src/lib.rs", &ordinary)]);
    let constructor = NOTES.replace("context.id()", "TenantContext::new(2).id()");
    run(&[("modules/notes/src/lib.rs", &constructor)], "`new` is an `impl` item");
    // Bí danh của kiểu cũng tính.
    let alias = NOTES
        .replace(
            "use autoxide_kernel::tenancy::TenantContext;",
            "use autoxide_kernel::tenancy::TenantContext as Ctx;",
        )
        .replace("&TenantContext", "&Ctx")
        .replace("context.id()", "Ctx::new(2).id()");
    run(&[("modules/notes/src/lib.rs", &alias)], "`new` is an `impl` item");
    let testing = NOTES.replace("context.id()", "autoxide_kernel::testing::all_tenants()");
    run(&[("modules/notes/src/lib.rs", &testing)], "`testing`");
}

#[test]
fn bo_cho_dung_cuoi_cung_ma_ma_testing_con_dung_thi_chay() {
    // `shared` còn được `audit` (chỉ khi bật `testing`) dùng: bỏ chỗ dùng ở `first` làm nó thành dead code ở bản
    // dựng binary.
    let removed = HELPERS
        .replace("pub fn first() -> u8 {\n    shared()\n}", "pub fn first() -> u8 {\n    1\n}");
    run(&[("crates/kernel/src/helpers.rs", &removed)], "changes code of autoxide-kernel");
}

#[test]
fn sua_trong_vung_vang_o_ban_binary_thi_bo() {
    // Mã chỉ lần workspace thấy (`testing`), mã test: bản dựng binary không thấy.
    let gated = HELPERS.replace(
        "pub fn audit() -> u8 {\n    shared()\n}",
        "pub fn audit() -> u8 {\n    shared() + 1\n}",
    );
    skipped(&[("crates/kernel/src/helpers.rs", &gated)]);
    let test = HELPERS.replace(
        "assert_eq!(super::first(), 1);",
        "assert_eq!(super::first(), 1);\n        let _ = 2;",
    );
    skipped(&[("crates/kernel/src/helpers.rs", &test)]);
    let reason = skipped(&[
        ("crates/kernel/src/testing.rs", "pub fn all_tenants() -> u8 {\n    2\n}\n"),
        ("crates/kernel/src/lib_tests.rs", "#[test]\nfn b() {}\n"),
        ("modules/notes/tests/integration/main.rs", "fn x() {}\n"),
        ("crates/kernel/locales/vi.json", "{}\n"),
    ]);
    assert!(reason.contains("no Rust file of the binary build changed"), "{reason}");
}

#[test]
fn ma_chi_ban_binary_co_hay_impl_trait_sau_feature_thi_chay() {
    let release_only = TENANCY.replace(
        "pub fn serve",
        "#[cfg(not(feature = \"testing\"))]\npub fn quiet() {}\n\npub fn serve",
    );
    run(&[("crates/kernel/src/tenancy.rs", &release_only)], "see differently");
    // `impl` trait sau feature cho kiểu có ở cả hai bản: dùng ngầm (`?`, `{:?}`) không lộ tên.
    let gated_impl = TENANCY.replace(
        "pub fn serve",
        "#[cfg(feature = \"testing\")]\nimpl Default for TenantContext {\n    fn default() -> Self {\n        Self(0)\n    }\n}\n\npub fn serve",
    );
    let body = NOTES.replace("items.len() as u8", "items.len() as u8 + 1");
    run(
        &[("crates/kernel/src/tenancy.rs", &gated_impl), ("modules/notes/src/lib.rs", &body)],
        "an `impl` of a trait",
    );
    let derive = TENANCY.replace(
        "pub struct TenantContext(u8);",
        "#[cfg_attr(feature = \"testing\", derive(Debug))]\npub struct TenantContext(u8);",
    );
    run(
        &[("crates/kernel/src/tenancy.rs", &derive), ("modules/notes/src/lib.rs", &body)],
        "derive",
    );
}

#[test]
fn file_dung_chung_proc_macro_build_script_va_manifest_thi_chay() {
    run(&[("Cargo.lock", "x")], "shared build files");
    run(&[("crates/macros/src/lib.rs", "pub fn x() {}\n")], "proc-macro crate");
    run(&[("crates/kernel/build.rs", "fn main() {}\n")], "build file");
    run(&[("modules/notes/Cargo.toml", "[package]\n")], "build file");
}

#[test]
fn file_moi_cua_ban_binary_duoc_xet_nhu_moi_dong_deu_doi() {
    let added = format!("{KERNEL_LIB}mod extra;\n");
    run(
        &[
            ("crates/kernel/src/lib.rs", &added),
            ("crates/kernel/src/extra.rs", "pub fn extra() -> u8 {\n    2\n}\n"),
        ],
        "changes code of autoxide-kernel",
    );
    skipped(&[("crates/app/src/extra.rs", "pub fn extra() -> u8 {\n    2\n}\n")]);
    run(
        &[
            ("crates/kernel/src/lib.rs", &added),
            (
                "crates/kernel/src/extra.rs",
                "pub fn extra() -> u8 {\n    crate::helpers::shared()\n}\n",
            ),
        ],
        "changes code of autoxide-kernel",
    );
}

#[test]
fn dua_dong_co_san_vao_vung_test_la_dong_doi() {
    // `first` thành mã test: dòng của nó đổi trạng thái nên được xét như dòng xoá ở bản dựng binary — bỏ chỗ dùng
    // cuối của `shared` ngoài `testing`.
    let moved = HELPERS.replace("pub fn first", "#[cfg(test)]\npub fn first");
    run(&[("crates/kernel/src/helpers.rs", &moved)], "changes code of autoxide-kernel");
}

#[test]
fn crate_ma_crate_co_feature_khac_dung_thi_doi_ma_la_chay() {
    // `address` (feature khác) có mã chỉ bản binary thấy gọi `util`: đổi tên trong `util` làm bản binary đỏ.
    let renamed = "pub fn util2() -> u8 {\n    1\n}\n";
    run(&[("crates/util/src/lib.rs", renamed)], "changes code of autoxide-util");
    skipped(&[("crates/util/src/lib.rs", "// util\npub fn util() -> u8 {\n    1\n}\n")]);
}

#[test]
fn impl_trait_generic_sau_feature_va_macro_dat_cfg_thi_chay() {
    let body = NOTES.replace("items.len() as u8", "items.len() as u8 + 1");
    // Dấu phẩy trong `<…>` không cắt vùng `cfg`: `impl` trait sau feature vẫn bị thấy.
    let generic = TENANCY.replace(
        "pub fn serve",
        "#[cfg(feature = \"testing\")]\nimpl<A: Into<u8>, B> From<(A, B)> for TenantContext {\n    fn from(p: (A, B)) -> Self {\n        Self(p.0.into())\n    }\n}\n\npub fn serve",
    );
    run(
        &[("crates/kernel/src/tenancy.rs", &generic), ("modules/notes/src/lib.rs", &body)],
        "an `impl` of a trait",
    );
    let wrapper = format!(
        "{TENANCY}\nmacro_rules! gate {{\n    ($i:item) => {{\n        #[cfg(feature = \"testing\")]\n        $i\n    }};\n}}\n"
    );
    run(
        &[("crates/kernel/src/tenancy.rs", &wrapper), ("modules/notes/src/lib.rs", &body)],
        "feature condition",
    );
}

#[test]
fn bien_the_sau_feature_lam_ten_enum_thanh_ten_can_tranh() {
    let variant = TENANCY.replace(
        "pub fn serve",
        "pub enum Kind {\n    A,\n    #[cfg(feature = \"testing\")]\n    B,\n}\n\npub fn serve",
    );
    let matched = NOTES.replace(
        "context.id() + items.len() as u8",
        "let kind = autoxide_kernel::tenancy::Kind::A;\n    let _ = match kind { autoxide_kernel::tenancy::Kind::A => 1, _ => 2 };\n    context.id() + items.len() as u8",
    );
    // `match` có `_`: thiếu biến thể `B` ở bản binary thì nhánh `_` thành thừa.
    run(
        &[("crates/kernel/src/tenancy.rs", &variant), ("modules/notes/src/lib.rs", &matched)],
        "changes code",
    );
    let mut base_now = base();
    base_now.insert("crates/kernel/src/tenancy.rs".to_owned(), variant.clone());
    let mut current = base_now.clone();
    current.insert("modules/notes/src/lib.rs".to_owned(), matched);
    let (needed, reason) = needed(
        &workspace(),
        &["modules/notes/src/lib.rs".to_owned()],
        &crates(),
        &Memory { base: base_now, current },
    );
    assert!(needed && reason.contains("`Kind`"), "{reason}");
}
