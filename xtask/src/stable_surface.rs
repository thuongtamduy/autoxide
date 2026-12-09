//! Danh sách bề mặt Rust ổn định (`xtask/stable-surface.txt`) và luật của nó trong `cargo xtask stable-signatures`.
//!
//! Hợp đồng Rust ổn định của 1.0 (`docs/COMPATIBILITY.md`, mục "Rust API for modules") chỉ gồm một tập nhỏ đường của
//! `autoxide-kernel`, `autoxide-testkit` và `autoxide`; phần còn lại của ba crate này đổi tự do. File danh sách là
//! nguồn duy nhất của tập đó, hai việc dựa vào nó:
//!
//! - Chữ ký (kiểu thư viện bọc, kiểu thử nghiệm) chỉ kiểm cho mục thuộc danh sách: [`Surface::covered_ids`].
//! - Luật `stable-surface` ([`check`]): mọi **đường công khai** của bản dựng mặc định (kể cả đường do `pub use`) phải
//!   nằm trong danh sách, nếu không là vi phạm — bề mặt không âm thầm phình lại khi ai đó thêm `pub`. Mục `pub` cũ
//!   chưa gỡ nằm ở `xtask/stable-surface-baseline.txt` (theo số mục mỗi file, chỉ giảm) cho tới khi các cụm B–F của G18
//!   đưa chúng sang `unstable::` / `host::` / `pub(crate)`. Luật `stable-surface-list`: dòng của danh sách không khớp
//!   đường nào (gõ sai, hay mục ổn định đã bị xoá / đổi tên) cũng là vi phạm.
//!
//! Định dạng danh sách: mỗi dòng một đường đầy đủ (`autoxide_kernel::db::Find`), `#` mở chú thích. Một dòng phủ chính
//! nó và mọi thứ nằm dưới nó (`autoxide_kernel::error` phủ cả mô-đun `error`). Hàm, trường, biến thể của một kiểu
//! đi theo kiểu đó; thêm hàm vào kiểu ổn định là thay đổi tương thích nên không cần ghi từng cái.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use crate::boundaries::Violation;
use crate::stable_signatures::{Doc, id_of, ids, is_public, location};

/// File danh sách đường ổn định.
pub const LIST: &str = "xtask/stable-surface.txt";

/// Chỗ cũ của luật `stable-surface` (cùng định dạng `security-baseline.txt`): mục `pub` chưa thuộc danh sách.
pub const BASELINE: &str = "xtask/stable-surface-baseline.txt";

/// Một dòng của danh sách: đường và số dòng (để báo lỗi).
#[derive(Debug, Clone)]
pub struct Surface {
    entries: Vec<(String, usize)>,
}

impl Surface {
    pub fn parse(text: &str) -> Self {
        let entries = text
            .lines()
            .enumerate()
            .filter_map(|(index, line)| {
                let path = line.split('#').next().unwrap_or_default().trim();
                (!path.is_empty()).then(|| (path.to_owned(), index + 1))
            })
            .collect();
        Self { entries }
    }

    /// `path` là một dòng của danh sách hay nằm dưới một dòng.
    fn covers(&self, path: &str) -> bool {
        self.entries.iter().any(|(entry, _)| is_under(path, entry))
    }

    /// Id (trong rustdoc JSON của crate) của mọi mục được danh sách phủ, để chữ ký của chúng được kiểm.
    pub fn covered_ids(&self, doc: &Doc<'_>) -> Vec<String> {
        let mut found: Vec<String> = public_paths(doc)
            .into_iter()
            .filter(|entry| self.covers(&entry.path))
            .map(|entry| entry.id)
            .collect();
        found.sort();
        found.dedup();
        found
    }
}

/// `path` bằng `prefix` hay nằm dưới nó (`prefix::…`).
fn is_under(path: &str, prefix: &str) -> bool {
    path == prefix || path.strip_prefix(prefix).is_some_and(|rest| rest.starts_with("::"))
}

/// Một đường công khai của crate: tên đầy đủ, id đích, loại, và `file:dòng` nơi khai (dòng `pub use` nếu là đường
/// do `pub use` tạo ra, vì đó là chỗ gỡ đường).
struct PublicPath {
    path: String,
    id: String,
    module: bool,
    location: String,
}

/// Mọi đường công khai đi tới được từ gốc crate: mô-đun công khai, `pub use` (glob thì mọi con công khai của đích).
fn public_paths(doc: &Doc<'_>) -> Vec<PublicPath> {
    let Some(root) = doc.index.get(&doc.root) else { return Vec::new() };
    let name = root.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut found = Vec::new();
    walk_module(doc, &doc.root, &name, std::slice::from_ref(&doc.root), &mut found);
    found
}

fn walk_module(
    doc: &Doc<'_>,
    module: &str,
    prefix: &str,
    stack: &[String],
    found: &mut Vec<PublicPath>,
) {
    let Some(items) = doc
        .index
        .get(module)
        .and_then(|item| item.get("inner"))
        .and_then(|inner| inner.get("module"))
        .and_then(|module| module.get("items"))
    else {
        return;
    };
    for child in ids(Some(items)) {
        walk_child(doc, &child, prefix, stack, None, found);
    }
}

/// `at` là vị trí của dòng `pub use` đã dẫn tới đây (glob không đặt: mỗi con có vị trí của nó).
fn walk_child(
    doc: &Doc<'_>,
    child: &str,
    prefix: &str,
    stack: &[String],
    at: Option<&str>,
    found: &mut Vec<PublicPath>,
) {
    let Some(item) = doc.index.get(child) else { return };
    if !is_public(item) {
        return;
    }
    let Some(inner) = item.get("inner").and_then(Value::as_object) else { return };
    if let Some(import) = inner.get("use") {
        let Some(target) = import.get("id").and_then(id_of) else { return };
        let target_item = doc.index.get(&target);
        if import.get("is_glob").and_then(Value::as_bool) == Some(true) {
            if stack.contains(&target) {
                return;
            }
            let Some(target_module) = target_item.and_then(|item| module_items(item)) else {
                return;
            };
            let mut deeper = stack.to_vec();
            deeper.push(target);
            for grandchild in ids(Some(target_module)) {
                walk_child(doc, &grandchild, prefix, &deeper, None, found);
            }
            return;
        }
        let name = import.get("name").and_then(Value::as_str).unwrap_or_default();
        let here = location(item);
        // Đích ngoài crate (macro derive, `async_trait`…) không có trong `index`: vẫn là một đường công khai.
        let is_module = target_item.is_some_and(|item| module_items(item).is_some());
        push(found, prefix, name, &target, is_module, at.unwrap_or(&here));
        if is_module && !stack.contains(&target) {
            let mut deeper = stack.to_vec();
            deeper.push(target.clone());
            walk_module(doc, &target, &format!("{prefix}::{name}"), &deeper, found);
        }
        return;
    }
    let Some(name) = item.get("name").and_then(Value::as_str) else { return };
    let is_module = module_items(item).is_some();
    push(found, prefix, name, child, is_module, at.unwrap_or(&location(item)));
    if is_module && !stack.iter().any(|seen| seen == child) {
        let mut deeper = stack.to_vec();
        deeper.push(child.to_owned());
        walk_module(doc, child, &format!("{prefix}::{name}"), &deeper, found);
    }
}

fn module_items(item: &Value) -> Option<&Value> {
    item.get("inner")?.get("module")?.get("items")
}

fn push(
    found: &mut Vec<PublicPath>,
    prefix: &str,
    name: &str,
    id: &str,
    module: bool,
    location: &str,
) {
    found.push(PublicPath {
        path: format!("{prefix}::{name}"),
        id: id.to_owned(),
        module,
        location: location.to_owned(),
    });
}

/// Luật `stable-surface` và `stable-surface-list` cho một crate (`json` = rustdoc JSON của nó, bản dựng mặc định).
pub fn check(json: &Value, surface: &Surface) -> Result<Vec<Violation>, String> {
    let doc = Doc::new(json)?;
    let paths = public_paths(&doc);
    let krate = paths
        .first()
        .and_then(|entry| entry.path.split("::").next())
        .map(str::to_owned)
        .or_else(|| {
            doc.index.get(&doc.root).and_then(|item| item.get("name")?.as_str().map(str::to_owned))
        })
        .unwrap_or_default();
    let mut violations = Vec::new();
    for entry in &paths {
        // Mô-đun chỉ là chỗ chứa: mục trong nó mới là bề mặt.
        if entry.module || surface.covers(&entry.path) {
            continue;
        }
        violations.push(Violation {
            rule: "stable-surface",
            location: entry.location.clone(),
            message: format!(
                "`{}` is public in the default build but not in {LIST} — make it `pub(crate)`, move it under \
                 `unstable::` / `host::`, or add it to the list on purpose (it then becomes a stable contract)",
                entry.path
            ),
        });
    }
    let known: HashSet<&str> = paths.iter().map(|entry| entry.path.as_str()).collect();
    for (entry, line) in &surface.entries {
        if entry.split("::").next() != Some(krate.as_str()) {
            continue;
        }
        let used = known.contains(entry.as_str())
            || paths.iter().any(|path| path.path.starts_with(&format!("{entry}::")));
        if !used {
            violations.push(Violation {
                rule: "stable-surface-list",
                location: format!("{LIST}:{line}"),
                message: format!(
                    "`{entry}` is listed as stable but is not a public path of `{krate}` — a typo, or a stable \
                     item that was removed or renamed (a break)"
                ),
            });
        }
    }
    violations.sort_by(|a, b| (&a.location, &a.message).cmp(&(&b.location, &b.message)));
    violations.dedup();
    Ok(violations)
}

/// Nội dung mới của [`BASELINE`] từ các vi phạm `stable-surface` hiện có (`cargo xtask stable-signatures
/// --update-baseline`). Chỉ giảm: chưa có file (hay file rỗng) thì ghi mới hoàn toàn; đã có mà file nào nhiều mục hơn số
/// đã ghi thì từ chối (đó là mục `pub` mới: gỡ nó hay thêm vào danh sách, không ghi vào chỗ cũ).
pub fn render_baseline(violations: &[Violation], existing: &str) -> Result<String, String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for violation in violations.iter().filter(|violation| violation.rule == "stable-surface") {
        let file =
            violation.location.rsplit_once(':').map_or(&*violation.location, |(file, _)| file);
        *counts.entry(file).or_default() += 1;
    }
    let old = parse_baseline(existing)?;
    if !old.is_empty() {
        let grown: Vec<String> = counts
            .iter()
            .filter(|(file, count)| **count > old.get(**file).copied().unwrap_or(0))
            .map(|(file, count)| {
                format!("{file} ({count} > {})", old.get(*file).copied().unwrap_or(0))
            })
            .collect();
        if !grown.is_empty() {
            return Err(format!(
                "the stable-surface baseline only shrinks, but these files have more public items than recorded: {}",
                grown.join(", ")
            ));
        }
    }
    let mut text = String::from(HEADER);
    for (file, count) in counts {
        text.push_str(&format!("stable-surface {count} {file}\n"));
    }
    Ok(text)
}

const HEADER: &str = "# Chỗ cũ của luật `stable-surface` (`cargo xtask stable-signatures`): mục `pub` của kernel / testkit / `autoxide` đi\n\
# tới được bằng đường công khai của bản dựng mặc định nhưng chưa nằm trong `xtask/stable-surface.txt`. Lý do còn đây: chúng\n\
# có từ trước luật và được chuyển dần sang `unstable::` / `host::` / `pub(crate)`; mỗi lần chuyển xong thì chạy\n\
# `cargo xtask stable-signatures --update-baseline` để hạ số. Chỉ giảm: mục `pub` mới thì đừng thêm vào đây — làm nó\n\
# `pub(crate)`, hay thêm vào danh sách ổn định có chủ ý. Định dạng `<luật> <số mục tối đa> <file khai>`; file do lệnh\n\
# trên sinh, không sửa tay.\n";

fn parse_baseline(text: &str) -> Result<BTreeMap<String, usize>, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [_, count, file] = fields.as_slice() else {
            return Err(format!("{BASELINE}: expected `<rule> <count> <path>`, got `{line}`"));
        };
        let count =
            count.parse::<usize>().map_err(|_| format!("{BASELINE}: `{count}` is not a count"))?;
        map.insert((*file).to_owned(), count);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Crate giả `k`: `pub mod db { pub struct Find; pub struct Sql; }`, `pub use db::Find as Query;` ở gốc,
    /// `pub use ext::Derive;` (đích ngoài crate), `pub fn top()`.
    fn doc() -> Value {
        let item = |name: &str, inner: Value, line: u64| json!({"name": name, "visibility": "public", "span": {"filename": "src/lib.rs", "begin": [line, 1]}, "inner": inner});
        let plain = json!({"struct": {"kind": {"plain": {"fields": []}}, "impls": []}});
        json!({
            "root": 0,
            "index": {
                "0": item("k", json!({"module": {"items": [1, 4, 5, 6]}}), 1),
                "1": item("db", json!({"module": {"items": [2, 3]}}), 2),
                "2": item("Find", plain.clone(), 3),
                "3": item("Sql", plain, 4),
                "4": {"name": null, "visibility": "public", "span": {"filename": "src/lib.rs", "begin": [8, 1]},
                      "inner": {"use": {"source": "db::Find", "name": "Query", "id": 2, "is_glob": false}}},
                "5": {"name": null, "visibility": "public", "span": {"filename": "src/lib.rs", "begin": [9, 1]},
                      "inner": {"use": {"source": "ext::Derive", "name": "Derive", "id": 99, "is_glob": false}}},
                "6": item("top", json!({"function": {"sig": {"inputs": [], "output": null}}}), 10),
            },
            "paths": {},
            "external_crates": {},
        })
    }

    fn found(list: &str) -> Vec<(String, String)> {
        check(&doc(), &Surface::parse(list))
            .unwrap()
            .into_iter()
            .map(|violation| (violation.rule.to_owned(), violation.location))
            .collect()
    }

    #[test]
    fn muc_pub_ngoai_danh_sach_bi_chan_o_dung_cho() {
        // `Sql` (khai ở dòng 4), `top` (dòng 10) và đường `Derive` (dòng `pub use` 9) chưa có trong danh sách.
        let list = "k::db::Find\nk::Query\n";
        assert_eq!(
            found(list),
            [
                ("stable-surface".to_owned(), "src/lib.rs:10".to_owned()),
                ("stable-surface".to_owned(), "src/lib.rs:4".to_owned()),
                ("stable-surface".to_owned(), "src/lib.rs:9".to_owned()),
            ]
        );
    }

    #[test]
    fn mot_dong_phu_ca_mo_dun_va_duong_re_xuat() {
        assert!(found("k::db\nk::Query\nk::Derive\nk::top\n").is_empty());
        // Bí danh `Query` là đường riêng: phủ `db::Find` không phủ `Query`.
        let violations = found("k::db\nk::Derive\nk::top\n");
        assert_eq!(violations, [("stable-surface".to_owned(), "src/lib.rs:8".to_owned())]);
    }

    #[test]
    fn tien_to_khong_khop_giua_ten() {
        // `k::db::Fin` không phủ `k::db::Find`.
        assert!(!is_under("k::db::Find", "k::db::Fin"));
        assert!(is_under("k::db::Find", "k::db"));
        assert!(is_under("k::db", "k::db"));
    }

    #[test]
    fn dong_khong_khop_duong_nao_bi_bao() {
        let violations = found("k\nk::db::Missing\nautoxide_other::x\n");
        // `k` phủ hết; `k::db::Missing` sai; dòng của crate khác bỏ qua.
        assert_eq!(violations, [("stable-surface-list".to_owned(), format!("{LIST}:2"))]);
    }

    #[test]
    fn danh_sach_phu_chi_dung_cho_chu_ky() {
        let surface = Surface::parse("k::db::Find\n");
        let doc_json = doc();
        let doc = Doc::new(&doc_json).unwrap();
        assert_eq!(surface.covered_ids(&doc), ["2"]);
    }

    #[test]
    fn baseline_chi_giam() {
        let violations = check(&doc(), &Surface::parse("")).unwrap();
        // Chưa có file: ghi mới.
        let text = render_baseline(&violations, "").unwrap();
        assert!(text.contains("stable-surface 5 src/lib.rs\n"), "{text}");
        // Số không đổi hay giảm: được ghi lại.
        assert!(render_baseline(&violations, &text).is_ok());
        // Một file nhiều mục hơn số đã ghi: từ chối.
        let smaller = text.replace("stable-surface 5", "stable-surface 4");
        assert!(render_baseline(&violations, &smaller).unwrap_err().contains("src/lib.rs (5 > 4)"));
    }
}
