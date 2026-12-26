//! `cargo xtask stable-signatures`: chữ ký của phần ổn
//! định trong các crate của [`CRATES`] (kernel, testkit, `autoxide`, và các crate module có `api` là hợp đồng:
//! [`CONTRACT_MODULES`]), đọc từ rustdoc JSON với **feature mặc định** (cộng `testing` của crate module có bản giả là
//! hợp đồng).
//!
//! Hai loại vi phạm, cùng tên luật `stable-signatures`:
//!
//! - Item công khai mang kiểu của thư viện kernel bọc (`crates/cli/wrapped-libraries.txt`): module dùng item đó sẽ phải khai
//!   thư viện, trái luật cách ly thư viện.
//! - Item ổn định lộ kiểu của mô-đun thử nghiệm (vd hàm của `StartContext` trả `Blocks`): module không bật feature
//!   vẫn gọi được, nên kiểu thử nghiệm lọt vào hợp đồng SemVer. Mô-đun thử nghiệm đọc từ các dòng `pub use crate::…`
//!   của `crates/kernel/src/unstable.rs` (một nguồn duy nhất); kiểu cố ý không gọi tên được (trait "sealed") không bị
//!   tính.
//!
//! Không có danh sách miễn: item nào vi phạm là đỏ.
//!
//! Rustdoc JSON chỉ có trên toolchain nightly; như `cargo semver-checks`, lệnh bật `RUSTC_BOOTSTRAP=1` cho toolchain
//! ghim. Dựng riêng ở `target/rustdoc-json` để không làm bẩn bản dựng của clippy và test. Mất một bản dựng tài liệu
//! (~2 phút lần đầu) nên không nằm trong `cargo xtask check` (kiểm rẻ) mà là bước riêng của gate và job riêng của CI.
//!
//! Cách đọc JSON: bắt đầu từ mô-đun gốc, đi theo mô-đun và `pub use` công khai → tập item **đi tới được bằng đường
//! công khai**; kiểu được nhắc trong chữ ký của chúng so theo **đường khai báo** (`paths` của rustdoc, vd
//! `autoxide_kernel::contracts::blocks::Blocks`). Item `#[doc(hidden)]` bị rustdoc bỏ hẳn, nên không bị tính.
//!
//! `impl Trait for KiểuỔnĐịnh` chỉ xét kiểu thử nghiệm (`impl From<unstable::X> for Y` cho module gọi `Y::from(x)` mà
//! không bật feature), không xét thư viện bọc: cài trait của thư viện ngoài (`impl IntoResponse for Error`) không bắt
//! module khai thư viện đó.
//!
//! Thêm một chiều ngược: item **khai** trong mô-đun thử nghiệm mà đi tới được bằng đường ổn định (một `pub use` lạc)
//! thì lặng lẽ thành hạng ổn định. Chỉ các item trong [`STABLE_FROM_UNSTABLE`] được cố ý như vậy.
//!
//! Luật `host-tier` ([`check_host`]): phần của hạng nội bộ (`crates/kernel/src/host.rs`) không đi tới được từ bản dựng
//! mặc định.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::process::Command;

use serde_json::Value;

use crate::boundaries::Violation;
use crate::stable_surface::{self, Surface};
use crate::workspace::Workspace;

pub mod command;
pub mod modules;
mod skeleton;

/// Crate có phần ổn định được kiểm: (tên package, tên crate trong JSON, feature bật thêm).
const CRATES: [(&str, &str, &[&str]); 6] = [
    ("autoxide-kernel", "autoxide_kernel", &[]),
    ("autoxide-testkit", "autoxide_testkit", &[]),
    // Phần công khai của crate `autoxide` chỉ có `Autoxide`; kiểm để mục `pub` mới không lọt vào im lặng.
    ("autoxide", "autoxide", &[]),
    // Module có `api` Rust là hợp đồng (module nghiệp vụ ở repo khác dùng `Files`, `Attachments`, `Notifier`): kiểm như
    // kernel, nên `pub` mới ở đây cũng phải vào `xtask/stable-surface.txt`.
    ("autoxide-files", "autoxide_files", &[]),
    // `testing`: `api::testing::FakeNotifier` cho test của module khác cũng là hợp đồng.
    ("autoxide-notifications", "autoxide_notifications", &["testing"]),
    ("autoxide-address", "autoxide_address", &[]),
];

/// Crate module có `api` Rust thuộc hợp đồng.
pub const CONTRACT_MODULES: [&str; 3] =
    ["autoxide-address", "autoxide-files", "autoxide-notifications"];

/// Dựng rustdoc JSON của các crate trong [`CRATES`] rồi kiểm. `Err` là lỗi dựng / đọc, không phải vi phạm.
pub fn run(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let root = &workspace.root;
    let module_crates = modules::module_crates(workspace);
    let libraries = wrapped_libraries()?;
    let unstable = unstable_modules(
        &std::fs::read_to_string(root.join(UNSTABLE_FILE))
            .map_err(|error| format!("{UNSTABLE_FILE}: {error}"))?,
    );
    let host = unstable_modules(
        &std::fs::read_to_string(root.join(HOST_FILE))
            .map_err(|error| format!("{HOST_FILE}: {error}"))?,
    );
    let surface = Surface::parse(
        &std::fs::read_to_string(root.join(stable_surface::LIST))
            .map_err(|error| format!("{}: {error}", stable_surface::LIST))?,
    );
    let target_dir = root.join("target").join("rustdoc-json");
    let mut violations = Vec::new();
    for (package, krate, features) in CRATES {
        let status = Command::new("cargo")
            .args(["rustdoc", "-q", "--locked", "-p", package, "--lib"])
            .args(features.iter().flat_map(|feature| ["--features", feature]))
            .arg("--")
            .args(["-Z", "unstable-options", "--output-format", "json"])
            .current_dir(root)
            // Toolchain ghim là bản stable; rustdoc JSON còn sau `-Z` (như cargo-semver-checks làm).
            .env("RUSTC_BOOTSTRAP", "1")
            .env("CARGO_TARGET_DIR", &target_dir)
            .status()
            .map_err(|error| format!("cannot run cargo rustdoc: {error}"))?;
        if !status.success() {
            return Err(format!("cargo rustdoc -p {package} failed"));
        }
        let path = target_dir.join("doc").join(format!("{krate}.json"));
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let json: Value = serde_json::from_str(&text)
            .map_err(|error| format!("{}: not JSON: {error}", path.display()))?;
        violations.extend(check(&json, &libraries, &unstable, &STABLE_FROM_UNSTABLE, &surface)?);
        violations.extend(check_host(&json, &host)?);
        violations.extend(stable_surface::check(&json, &surface)?);
        // Một crate module không tự "nhắc tới module" khi nhắc tới chính nó.
        let others: std::collections::HashSet<String> =
            module_crates.iter().filter(|name| name.as_str() != krate).cloned().collect();
        violations.extend(modules::check_modules(&json, &others)?);
    }
    Ok(violations)
}

/// Item khai trong mô-đun thử nghiệm nhưng cố ý có đường ổn định (đường khai báo đầy đủ). Thêm vào đây là đưa item
/// lên hạng ổn định: cần một quyết định trong `docs/DECISIONS.md`.
const STABLE_FROM_UNSTABLE: [&str; 3] = [
    "autoxide_kernel::contracts::sms::PhoneNumber",
    "autoxide_kernel::data::tenancy::sandbox::TenantKind",
    "autoxide_kernel::data::tenancy::moves::TenantTableRows",
];

/// Nơi mở hạng thử nghiệm của kernel.
const UNSTABLE_FILE: &str = "crates/kernel/src/unstable.rs";

/// Nơi mở hạng nội bộ của kernel (feature `host`); cùng cách đọc các dòng `pub use crate::…` như [`UNSTABLE_FILE`].
const HOST_FILE: &str = "crates/kernel/src/host.rs";

/// Đường khai báo của các mô-đun (hay item) thử nghiệm, từ các dòng `pub use crate::…` của [`UNSTABLE_FILE`]:
/// `pub use crate::contracts::{sms, push};` → `autoxide_kernel::contracts::sms`, `…::push`; `pub use crate::data::sync;`
/// → `autoxide_kernel::data::sync`; `pub use crate::data::tenancy::sandbox::*;` → `autoxide_kernel::data::tenancy::sandbox`.
fn unstable_modules(text: &str) -> Vec<String> {
    let code: String = text
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" ");
    let mut prefixes = Vec::new();
    for statement in code.split(';') {
        // Câu có thể mở đầu bằng phần khác (`pub mod tenancy { … pub use crate::…`): lấy từ `pub use crate::`.
        let Some(start) = statement.find("pub use crate::") else { continue };
        let path = &statement[start + "pub use crate::".len()..];
        let path: String = path.chars().filter(|c| !c.is_whitespace()).collect();
        let base = |rest: &str| format!("autoxide_kernel::{rest}");
        if let Some((head, items)) = path.split_once("::{") {
            for item in items.trim_end_matches('}').split(',').filter(|item| !item.is_empty()) {
                prefixes.push(base(&format!("{head}::{item}")));
            }
        } else {
            prefixes.push(base(path.trim_end_matches("::*")));
        }
    }
    prefixes
}

/// Tên crate (dạng `snake_case` như trong rustdoc) của thư viện bọc.
fn wrapped_libraries() -> Result<HashSet<String>, String> {
    Ok(crate::library_layer::wrapped_libraries()
        .into_iter()
        .map(|name| name.replace('-', "_"))
        .collect())
}

/// Phần không dựng gì của [`run`]: kiểm một rustdoc JSON.
pub fn check(
    json: &Value,
    libraries: &HashSet<String>,
    unstable: &[String],
    allowed: &[&str],
    surface: &Surface,
) -> Result<Vec<Violation>, String> {
    let doc = Doc::new(json)?;
    let reachable = doc.reachable();
    // Chữ ký chỉ kiểm cho phần thuộc danh sách ổn định (`xtask/stable-surface.txt`): mục ngoài danh sách đổi tự do.
    let covered = doc.reachable_from(surface.covered_ids(&doc));
    let mut violations = Vec::new();
    for id in &covered.checked {
        let Some(item) = doc.index.get(id) else { continue };
        let mut found = BTreeSet::new();
        references(item.get("inner").unwrap_or(&Value::Null), &mut found);
        for reference in found {
            // Hai luật, hai câu sửa khác nhau (`cargo autoxide` in gợi ý theo tên luật).
            let (rule, problem) = match doc.problem(&reference, &reachable.ids, libraries, unstable)
            {
                Some(Problem::Library(problem)) => ("stable-signatures", problem),
                Some(Problem::Experimental(problem)) => ("stable-signatures-unstable", problem),
                None => continue,
            };
            violations.push(Violation {
                rule,
                location: location(item),
                message: format!("`{}` {problem}", doc.name(item)),
            });
        }
    }
    for id in &covered.trait_impls {
        let Some(item) = doc.index.get(id) else { continue };
        let block = item.get("inner").and_then(|inner| inner.get("impl")).unwrap_or(&Value::Null);
        // Cài một trait thử nghiệm (`impl DnsTxtLookup for FakeDns`): chỉ gọi được khi bật feature, nên phần này
        // thuộc hạng thử nghiệm cùng trait — không xét.
        let trait_id = block.get("trait").and_then(|t| t.get("id")).and_then(id_of);
        if trait_id.as_ref().is_some_and(|id| {
            !reachable.ids.contains(id)
                && doc.declared_path(id).is_some_and(|full| is_unstable(&full, unstable))
        }) {
            continue;
        }
        let mut found = BTreeSet::new();
        for part in ["trait", "for", "generics"] {
            references(block.get(part).unwrap_or(&Value::Null), &mut found);
        }
        // Hàm và kiểu gắn kèm của `impl` (`type Output = unstable::X;`).
        for member in ids(block.get("items")) {
            if let Some(inner) = doc.index.get(&member).and_then(|member| member.get("inner")) {
                references(inner, &mut found);
            }
        }
        for reference in found {
            if let Some(Problem::Experimental(problem)) =
                doc.problem(&reference, &reachable.ids, &HashSet::new(), unstable)
            {
                violations.push(Violation {
                    rule: "stable-signatures-unstable",
                    location: location(item),
                    message: format!("`{}` {problem}", impl_name(block)),
                });
            }
        }
    }
    for id in &reachable.ids {
        let Some(full) = doc.declared_path(id) else { continue };
        // Danh sách cho phép gồm cả phần của item đó (hàm, biến thể của enum).
        let allowed_item =
            allowed.iter().any(|path| full == *path || full.starts_with(&format!("{path}::")));
        if !is_unstable(&full, unstable) || allowed_item {
            continue;
        }
        let at = doc.index.get(id).map(|item| location(item)).unwrap_or_else(|| full.clone());
        violations.push(Violation {
            rule: "stable-signatures-unstable",
            location: at,
            message: format!(
                "`{full}` is declared in an experimental module but reachable without `unstable::` — \
                 move the `pub use` under `crates/kernel/src/unstable.rs`, or promote it to stable with a decision"
            ),
        });
    }
    violations.sort_by(|a, b| (&a.location, &a.message).cmp(&(&b.location, &b.message)));
    violations.dedup();
    Ok(violations)
}

/// Chiều âm của hạng nội bộ (luật `host-tier`): với feature mặc định, không item nào khai trong mô-đun của
/// `autoxide_kernel::host` (`host` = đường khai báo đọc từ [`HOST_FILE`]) đi tới được bằng đường công khai, và không
/// chữ ký ổn định nào nhắc kiểu của chúng. Thêm đường là thay đổi tương thích nên `cargo semver-checks` không bắt một
/// `pub use crate::data::backup` lạc quay lại đường ổn định; luật này bắt.
pub fn check_host(json: &Value, host: &[String]) -> Result<Vec<Violation>, String> {
    let doc = Doc::new(json)?;
    let reachable = doc.reachable();
    let mut violations = Vec::new();
    for id in &reachable.ids {
        let Some(full) = doc.declared_path(id) else { continue };
        if !is_unstable(&full, host) {
            continue;
        }
        let at = doc.index.get(id).map(|item| location(item)).unwrap_or_else(|| full.clone());
        violations.push(Violation {
            rule: "host-tier",
            location: at,
            message: format!(
                "`{full}` belongs to the kernel's internal tier (`autoxide_kernel::host`, feature `host`) but is \
                 reachable from the default build — remove the stable `pub use`"
            ),
        });
    }
    for id in &reachable.checked {
        let Some(item) = doc.index.get(id) else { continue };
        let mut found = BTreeSet::new();
        references(item.get("inner").unwrap_or(&Value::Null), &mut found);
        for reference in found {
            let full = doc.declared_path(&reference.id).unwrap_or_else(|| reference.path.clone());
            if reachable.ids.contains(&reference.id) || !is_unstable(&full, host) {
                continue;
            }
            violations.push(Violation {
                rule: "host-tier",
                location: location(item),
                message: format!(
                    "`{}` exposes `{full}`, which is the kernel's internal tier (`autoxide_kernel::host`)",
                    doc.name(item)
                ),
            });
        }
    }
    violations.sort_by(|a, b| (&a.location, &a.message).cmp(&(&b.location, &b.message)));
    violations.dedup();
    Ok(violations)
}

/// Loại vi phạm (mỗi loại một tên luật) kèm câu mô tả.
enum Problem {
    /// Kiểu của thư viện kernel bọc.
    Library(String),
    /// Kiểu thử nghiệm (`unstable::`).
    Experimental(String),
}

/// Một kiểu được nhắc trong chữ ký: id trong rustdoc và đường dẫn như viết trong mã.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Reference {
    id: String,
    path: String,
}

pub(crate) struct Doc<'a> {
    pub(crate) root: String,
    pub(crate) index: HashMap<String, &'a Value>,
    paths: &'a serde_json::Map<String, Value>,
    crates: &'a serde_json::Map<String, Value>,
}

/// Item đi tới được bằng đường công khai (`ids`, kể cả item của crate khác được `pub use`) và phần trong đó có chữ ký
/// cần kiểm (`checked`).
struct Reachable {
    ids: HashSet<String>,
    checked: BTreeSet<String>,
    /// `impl Trait for` của kiểu đi tới được (bỏ `impl` tự sinh và `impl<T> … for T` chung).
    trait_impls: BTreeSet<String>,
}

impl<'a> Doc<'a> {
    pub(crate) fn new(json: &'a Value) -> Result<Self, String> {
        let field = |name: &str| json.get(name).ok_or(format!("rustdoc JSON has no `{name}`"));
        let root = id_of(field("root")?).ok_or("rustdoc JSON: `root` is not an id")?;
        let index = field("index")?
            .as_object()
            .ok_or("rustdoc JSON: `index` is not an object")?
            .iter()
            .map(|(id, item)| (id.clone(), item))
            .collect();
        let paths = field("paths")?.as_object().ok_or("rustdoc JSON: `paths` is not an object")?;
        let crates = field("external_crates")?
            .as_object()
            .ok_or("rustdoc JSON: `external_crates` is not an object")?;
        Ok(Self { root, index, paths, crates })
    }

    fn reachable(&self) -> Reachable {
        self.reachable_from(vec![self.root.clone()])
    }

    /// Như [`Doc::reachable`], nhưng đi từ các item cho trước (item của danh sách ổn định) thay vì từ gốc crate.
    fn reachable_from(&self, starts: Vec<String>) -> Reachable {
        let mut reachable = Reachable {
            ids: HashSet::new(),
            checked: BTreeSet::new(),
            trait_impls: BTreeSet::new(),
        };
        let mut stack = starts;
        while let Some(id) = stack.pop() {
            if !reachable.ids.insert(id.clone()) {
                continue;
            }
            let Some(item) = self.index.get(&id) else { continue };
            let Some(inner) = item.get("inner").and_then(Value::as_object) else { continue };
            for (kind, body) in inner {
                match kind.as_str() {
                    "module" => {
                        for child in ids(body.get("items")) {
                            self.visit_child(&child, &mut stack);
                        }
                    }
                    "struct" => {
                        reachable.checked.insert(id.clone());
                        if let Some(kind) = body.get("kind") {
                            // `plain` có `fields`, `tuple` là mảng id (có thể `null` cho trường riêng).
                            let fields = kind
                                .get("plain")
                                .and_then(|plain| plain.get("fields"))
                                .or_else(|| kind.get("tuple"));
                            for field in ids(fields) {
                                self.visit_public(&field, &mut stack);
                            }
                        }
                        self.visit_impls(body, &mut stack, &mut reachable.trait_impls);
                    }
                    "enum" => {
                        reachable.checked.insert(id.clone());
                        stack.extend(ids(body.get("variants")));
                        self.visit_impls(body, &mut stack, &mut reachable.trait_impls);
                    }
                    "union" => {
                        reachable.checked.insert(id.clone());
                        self.visit_impls(body, &mut stack, &mut reachable.trait_impls);
                    }
                    "variant" => {
                        let fields = body.get("kind").and_then(|kind| {
                            kind.get("tuple")
                                .or_else(|| kind.get("struct").and_then(|s| s.get("fields")))
                        });
                        stack.extend(ids(fields));
                    }
                    "trait" => {
                        reachable.checked.insert(id.clone());
                        stack.extend(ids(body.get("items")));
                    }
                    "impl" => {
                        stack.extend(ids(body.get("items")));
                    }
                    "function" | "struct_field" | "type_alias" | "constant" | "static"
                    | "assoc_const" | "assoc_type" => {
                        reachable.checked.insert(id.clone());
                    }
                    _ => {}
                }
            }
        }
        reachable
    }

    /// Con của một mô-đun: item công khai, hay đích của `pub use` (glob thì mọi con công khai của đích).
    fn visit_child(&self, child: &str, stack: &mut Vec<String>) {
        let Some(item) = self.index.get(child) else { return };
        if !is_public(item) {
            return;
        }
        let Some(import) = item.get("inner").and_then(|inner| inner.get("use")) else {
            stack.push(child.to_owned());
            return;
        };
        let Some(target) = import.get("id").and_then(id_of) else { return };
        if import.get("is_glob").and_then(Value::as_bool) == Some(true) {
            let items = self
                .index
                .get(&target)
                .and_then(|module| module.get("inner"))
                .and_then(|inner| inner.get("module"))
                .and_then(|module| module.get("items"));
            for grandchild in ids(items) {
                self.visit_child(&grandchild, stack);
            }
        } else {
            stack.push(target);
        }
    }

    fn visit_public(&self, id: &str, stack: &mut Vec<String>) {
        if self.index.get(id).is_some_and(|item| is_public(item)) {
            stack.push(id.to_owned());
        }
    }

    /// `impl` riêng của kiểu: hàm công khai trong đó là chữ ký của kiểu. `impl Trait for` gom vào `trait_impls`.
    fn visit_impls(
        &self,
        body: &Value,
        stack: &mut Vec<String>,
        trait_impls: &mut BTreeSet<String>,
    ) {
        for id in ids(body.get("impls")) {
            let Some(inner) = self.index.get(&id).and_then(|item| item.get("inner")) else {
                continue;
            };
            let Some(block) = inner.get("impl") else { continue };
            let is_trait_impl = block.get("trait").is_some_and(|t| !t.is_null());
            let is_blanket = block.get("blanket_impl").is_some_and(|t| !t.is_null());
            if block.get("is_synthetic").and_then(Value::as_bool) == Some(true) || is_blanket {
                continue;
            }
            if is_trait_impl {
                trait_impls.insert(id);
                continue;
            }
            for item in ids(block.get("items")) {
                self.visit_public(&item, stack);
            }
        }
    }

    /// Kiểu được nhắc có vấn đề không: thuộc thư viện bọc, hay thuộc mô-đun thử nghiệm của kernel.
    fn problem(
        &self,
        reference: &Reference,
        reachable: &HashSet<String>,
        libraries: &HashSet<String>,
        unstable: &[String],
    ) -> Option<Problem> {
        let summary = self.paths.get(&reference.id)?;
        let krate = summary.get("crate_id").and_then(id_of)?;
        let full = self.declared_path(&reference.id).unwrap_or_else(|| reference.path.clone());
        // Đường khai báo trong `paths` bắt đầu bằng tên crate (`autoxide_kernel::…`), dù là chính crate hay crate ngoài.
        // Kiểu khai trong mô-đun thử nghiệm mà cũng có đường ổn định (`phone::PhoneNumber`, `tenancy::TenantKind`) thì
        // không tính: `reachable` là các item đi tới được bằng đường công khai với feature mặc định.
        let experimental = !reachable.contains(&reference.id) && is_unstable(&full, unstable);
        if experimental {
            return Some(Problem::Experimental(format!(
                "exposes `{full}`, which is experimental (`autoxide_kernel::unstable::…`, feature `unstable`)"
            )));
        }
        if krate == "0" {
            return None;
        }
        let name = self.crates.get(&krate)?.get("name")?.as_str()?;
        libraries.contains(name).then(|| {
            Problem::Library(format!("exposes `{full}` from the wrapped library `{name}`"))
        })
    }

    /// Đường khai báo đầy đủ (`autoxide_kernel::…`) của item có trong `paths`.
    fn declared_path(&self, id: &str) -> Option<String> {
        let parts = self.paths.get(id)?.get("path")?.as_array()?;
        Some(parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("::"))
    }

    fn name(&self, item: &Value) -> String {
        item.get("name").and_then(Value::as_str).unwrap_or("<unnamed>").to_owned()
    }
}

/// Đường khai báo nằm trong một mô-đun (hay là một item) thử nghiệm.
fn is_unstable(full: &str, unstable: &[String]) -> bool {
    unstable.iter().any(|prefix| full == prefix || full.starts_with(&format!("{prefix}::")))
}

/// `impl Trait for Type` để báo lỗi.
fn impl_name(block: &Value) -> String {
    let path = |value: Option<&Value>| {
        value
            .and_then(|value| value.get("path").or_else(|| value.pointer("/resolved_path/path")))
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned()
    };
    format!("impl {} for {}", path(block.get("trait")), path(block.get("for")))
}

pub(crate) fn is_public(item: &Value) -> bool {
    matches!(item.get("visibility").and_then(Value::as_str), Some("public" | "default"))
}

/// Id của rustdoc: số (định dạng hiện tại) hay chuỗi (định dạng cũ).
pub(crate) fn id_of(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => Some(text.clone()),
        _ => None,
    }
}

pub(crate) fn ids(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(id_of).collect())
        .unwrap_or_default()
}

/// Mọi đường dẫn tới kiểu hay trait trong một phần của JSON: đối tượng có `path` (chuỗi) và `id`.
fn references(value: &Value, found: &mut BTreeSet<Reference>) {
    match value {
        Value::Object(map) => {
            if let (Some(Value::String(path)), Some(id)) =
                (map.get("path"), map.get("id").and_then(id_of))
            {
                found.insert(Reference { id, path: path.clone() });
            }
            for child in map.values() {
                references(child, found);
            }
        }
        Value::Array(list) => {
            for child in list {
                references(child, found);
            }
        }
        _ => {}
    }
}

/// `file:dòng` của item (đường dẫn tương đối so với gốc workspace, như rustdoc ghi).
pub(crate) fn location(item: &Value) -> String {
    let span = item.get("span");
    let file = span.and_then(|span| span.get("filename")).and_then(Value::as_str).unwrap_or("?");
    let line = span
        .and_then(|span| span.get("begin"))
        .and_then(Value::as_array)
        .and_then(|begin| begin.first())
        .and_then(Value::as_u64)
        .unwrap_or(0);
    format!("{file}:{line}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Crate giả: `pub fn open() -> Hidden` (Hidden là kiểu thử nghiệm), `pub fn conn() -> sea_orm::Db`,
    /// `pub fn fine() -> Shown`.
    fn doc() -> Value {
        let function = |name: &str, output: Value| {
            json!({"name": name, "visibility": "public", "span": {"filename": "src/lib.rs", "begin": [3, 1]},
                   "inner": {"function": {"sig": {"inputs": [], "output": output}}}})
        };
        let plain = |name: &str| json!({"name": name, "visibility": "public", "inner": {"struct": {"kind": {"plain": {"fields": []}}, "impls": []}}});
        json!({
            "root": 0,
            "index": {
                "0": {"name": "k", "visibility": "public", "inner": {"module": {"items": [1, 2, 3, 4]}}},
                "1": function("open", json!({"resolved_path": {"path": "Hidden", "id": 10, "args": null}})),
                "2": function("conn", json!({"resolved_path": {"path": "sea_orm::Db", "id": 20, "args": null}})),
                "3": function("fine", json!({"resolved_path": {"path": "Shown", "id": 11, "args": null}})),
                "4": {"name": null, "visibility": "public", "inner": {"use": {"source": "x::Shown", "name": "Shown", "id": 11, "is_glob": false}}},
                "10": plain("Hidden"),
                "11": plain("Shown"),
            },
            "paths": {
                "10": {"crate_id": 0, "path": ["k", "x", "Hidden"]},
                "11": {"crate_id": 0, "path": ["k", "x", "Shown"]},
                "20": {"crate_id": 7, "path": ["sea_orm", "Db"]},
            },
            "external_crates": {"7": {"name": "sea_orm"}},
        })
    }

    /// Danh sách ổn định phủ cả crate giả: các test này kiểm chữ ký, không kiểm phạm vi danh sách.
    fn all() -> Surface {
        Surface::parse("k\n")
    }

    fn unstable() -> Vec<String> {
        vec!["k::x::Hidden".to_owned()]
    }

    #[test]
    fn doc_danh_sach_mo_dun_thu_nghiem() {
        let text = "// chú thích\npub use crate::contracts::{einvoice, payment};\npub use crate::data::sync;\n\
                    pub mod tenancy {\n    pub use crate::data::tenancy::site::{Site, SiteQuery};\n    \
                    pub mod sandbox {\n        pub use crate::data::tenancy::sandbox::*;\n    }\n}\n";
        assert_eq!(
            unstable_modules(text),
            [
                "autoxide_kernel::contracts::einvoice",
                "autoxide_kernel::contracts::payment",
                "autoxide_kernel::data::sync",
                "autoxide_kernel::data::tenancy::site::Site",
                "autoxide_kernel::data::tenancy::site::SiteQuery",
                "autoxide_kernel::data::tenancy::sandbox",
            ]
        );
    }

    #[test]
    fn bat_kieu_thu_nghiem_va_thu_vien_boc() {
        let libraries = HashSet::from(["sea_orm".to_owned()]);
        let found = check(&doc(), &libraries, &unstable(), &[], &all()).unwrap();
        let messages: Vec<&str> = found.iter().map(|v| v.message.as_str()).collect();
        assert_eq!(found.len(), 2, "{messages:?}");
        assert!(messages.iter().any(|m| m.starts_with("`open`") && m.contains("k::x::Hidden")));
        assert!(messages.iter().any(|m| m.starts_with("`conn`") && m.contains("sea_orm")));
        // Mỗi loại một tên luật.
        let rule = |name: &str| found.iter().find(|v| v.message.starts_with(name)).unwrap().rule;
        assert_eq!(
            (rule("`open`"), rule("`conn`")),
            ("stable-signatures-unstable", "stable-signatures")
        );
        assert_eq!(found[0].location, "src/lib.rs:3");
    }

    #[test]
    fn chu_ky_chi_kiem_muc_thuoc_danh_sach() {
        // `open` và `conn` đều vi phạm, nhưng chỉ mục nằm trong danh sách ổn định mới bị kiểm.
        let libraries = HashSet::from(["sea_orm".to_owned()]);
        let only = |list: &str| {
            check(&doc(), &libraries, &unstable(), &[], &Surface::parse(list))
                .unwrap()
                .into_iter()
                .map(|violation| violation.message)
                .collect::<Vec<_>>()
        };
        let found = only("k::conn\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("`conn`"));
        assert!(only("k::fine\n").is_empty());
        assert!(only("").is_empty());
    }

    #[test]
    fn kieu_thu_nghiem_co_duong_on_dinh_thi_khong_bao() {
        // Cả `Hidden` và `Shown` khai trong `k::x` (thử nghiệm); `Shown` có `pub use` ở gốc nên là hạng ổn định.
        // Phải nằm trong danh sách cho phép; không thì là một `pub use` lạc.
        let found =
            check(&doc(), &HashSet::new(), &["k::x".to_owned()], &["k::x::Shown"], &all()).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].message.starts_with("`open`"));
    }

    #[test]
    fn hang_noi_bo_lot_ra_ban_dung_mac_dinh_thi_bao() {
        // `Shown` có `pub use` ở gốc: item nội bộ đi tới được bằng đường ổn định.
        let found = check_host(&doc(), &["k::x::Shown".to_owned()]).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].message.starts_with("`k::x::Shown` belongs"));
        assert!(found.iter().all(|v| v.rule == "host-tier"));
        // `open` trả `Hidden` (không đi tới được) khai trong mô-đun nội bộ: chữ ký ổn định lộ kiểu nội bộ.
        let found = check_host(&doc(), &["k::x::Hidden".to_owned()]).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].message.starts_with("`open` exposes `k::x::Hidden`"));
        assert!(check_host(&doc(), &[]).unwrap().is_empty());
    }

    #[test]
    fn kieu_rieng_khong_thu_nghiem_thi_khong_bao() {
        // `Hidden` không đi tới được bằng đường công khai nhưng không thuộc mô-đun thử nghiệm (như trait "sealed").
        assert!(check(&doc(), &HashSet::new(), &[], &[], &all()).unwrap().is_empty());
    }

    #[test]
    fn thu_vien_khong_boc_thi_khong_bao() {
        let found = check(&doc(), &HashSet::new(), &unstable(), &[], &all()).unwrap();
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn item_thu_nghiem_lot_ra_duong_on_dinh_thi_bao() {
        // `Shown` khai trong `k::x` (thử nghiệm), có `pub use` ở gốc mà không nằm trong danh sách cho phép.
        let found = check(&doc(), &HashSet::new(), &["k::x".to_owned()], &[], &all()).unwrap();
        let messages: Vec<&str> = found.iter().map(|v| v.message.as_str()).collect();
        assert_eq!(found.len(), 2, "{messages:?}");
        assert!(messages.iter().any(|m| m.starts_with("`k::x::Shown` is declared")));
        assert!(found.iter().all(|v| v.rule == "stable-signatures-unstable"));
    }

    /// `doc()` thêm `impl From<Hidden> for Shown` (và một `impl From<Shown> for Shown` vô hại, một `impl` chung).
    fn doc_with_impls() -> Value {
        let mut json = doc();
        let from = |argument: u64| {
            json!({"name": null, "visibility": "default", "span": {"filename": "src/x.rs", "begin": [9, 1]},
                   "inner": {"impl": {
                       "trait": {"path": "From", "id": 30, "args": {"angle_bracketed": {"args": [
                           {"type": {"resolved_path": {"path": "Hidden", "id": argument, "args": null}}}],
                           "constraints": []}}},
                       "for": {"resolved_path": {"path": "Shown", "id": 11, "args": null}},
                       "generics": {"params": [], "where_predicates": []},
                       "items": [], "is_synthetic": false, "blanket_impl": null}}})
        };
        let index = json["index"].as_object_mut().unwrap();
        index.insert("40".into(), from(10));
        index.insert("41".into(), from(11));
        let mut blanket = from(10);
        blanket["inner"]["impl"]["blanket_impl"] = json!({"generic": "T"});
        index.insert("42".into(), blanket);
        index.get_mut("11").unwrap()["inner"]["struct"]["impls"] = json!([40, 41, 42]);
        json["paths"]["30"] = json!({"crate_id": 1, "path": ["core", "convert", "From"]});
        json
    }

    #[test]
    fn impl_trait_nhan_kieu_thu_nghiem_thi_bao() {
        let found = check(&doc_with_impls(), &HashSet::new(), &unstable(), &[], &all()).unwrap();
        let messages: Vec<&str> = found.iter().map(|v| v.message.as_str()).collect();
        assert_eq!(found.len(), 2, "{messages:?}");
        let from = found.iter().find(|v| v.message.starts_with("`impl From for Shown`")).unwrap();
        assert_eq!(
            (from.rule, from.location.as_str()),
            ("stable-signatures-unstable", "src/x.rs:9")
        );
        assert!(from.message.contains("k::x::Hidden"));
    }

    #[test]
    fn cai_trait_thu_nghiem_thi_khong_bao() {
        // `From` coi như trait thử nghiệm (khai trong `core::convert`): cài nó thuộc hạng thử nghiệm.
        let unstable = vec!["k::x::Hidden".to_owned(), "core::convert".to_owned()];
        let found = check(&doc_with_impls(), &HashSet::new(), &unstable, &[], &all()).unwrap();
        assert!(found.iter().all(|v| v.message.starts_with("`open`")), "{found:?}");
    }

    #[test]
    fn impl_trait_khong_xet_thu_vien_boc() {
        // `From` coi như thuộc thư viện bọc: cài trait của thư viện ngoài không bị tính.
        let mut json = doc_with_impls();
        json["paths"]["30"]["crate_id"] = json!(7);
        let libraries = HashSet::from(["sea_orm".to_owned()]);
        let found = check(&json, &libraries, &[], &[], &all()).unwrap();
        assert!(found.iter().all(|v| v.message.starts_with("`conn`")), "{found:?}");
    }
}
