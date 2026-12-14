//! Vùng mã của một file mà hai lần dựng (binary / workspace) thấy khác nhau, và những thứ quanh nó mà quyết định của
//! `release-clippy` cần (xem đầu `release_clippy.rs`).
//!
//! Hai loại vùng:
//! - **vắng**: `#[cfg(P)]` (hay `#![cfg(P)]`) với `P` chắc chắn sai ở bản dựng binary — `test`,
//!   `feature = "testing"` của kernel, feature không ai bật… Bản dựng binary không bao giờ thấy mã trong đó: đổi gì
//!   trong đó cũng không đổi kết quả của nó. Nếu lần workspace thấy (`P` không chắc sai ở đó) thì tên trong vùng là tên
//!   cần tránh;
//! - **khác**: có ở bản dựng binary nhưng có thể khác lần workspace — `#[cfg(P)]` mà giá trị ở hai lần dựng có thể khác
//!   (`not(feature = "testing")`), thuộc tính khác nhắc feature khác nhau (`cfg_attr`, `unstable_pub(feature = …)`),
//!   `cfg!(…)` và mọi chỗ khác nhắc chuỗi tên feature đó (cả nhóm ngoặc chứa nó). Đổi trong đó → chạy.
//!
//! Bảo thủ: không xác định được thì vùng rộng ra hay coi là "khác" (thừa chỉ làm gate chạy bước kiểm).

use std::collections::BTreeSet;

use super::cfg::{self, Tri};
use super::items::{self, ImplBlock};
use super::tree::Tree;
use crate::rust_tokens::Token;

/// Bộ feature của crate ở hai lần dựng (mỗi bản dựng của crate một bộ).
pub struct Builds<'a> {
    pub release: &'a [BTreeSet<String>],
    pub workspace: &'a [BTreeSet<String>],
    /// Feature không bật ở mọi bản dựng.
    pub differing: &'a BTreeSet<String>,
}

/// Loại vùng; thứ tự: càng sau càng bảo thủ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Bản dựng binary không có. `in_workspace`: lần workspace (có thể) có.
    Absent { in_workspace: bool },
    /// Có ở bản dựng binary, có thể khác lần workspace.
    Differs,
}

impl Kind {
    /// Lần workspace thấy khác bản dựng binary: tên trong vùng là tên cần tránh.
    pub fn differs(self) -> bool {
        self != Kind::Absent { in_workspace: false }
    }
}

/// `mod x;` trong một vùng.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct GatedMod {
    pub name: String,
    pub location: Location,
    pub kind: Kind,
}

/// Chỗ file của một `mod x;`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Location {
    /// Chỗ quy ước (`x.rs` / `x/`), sau các mô-đun lồng trong file (`mod a { mod x; }` → `["a"]`).
    Conventional(Vec<String>),
    /// `#[path = "…"]` ở cấp ngoài cùng của file: tương đối so với thư mục của file khai.
    Path(String),
    /// Không biết chắc (`#[path]` trong mô-đun lồng, khai trong thân hàm): mọi file / thư mục tên `x`.
    Unknown,
}

/// Kết quả phân tích một file.
#[derive(Debug, Default)]
pub struct Shape {
    /// Dòng (đầu, cuối) của vùng "khác", gồm comment / tài liệu ngay trước nó.
    pub differs_lines: Vec<(usize, usize)>,
    /// Dòng (đầu, cuối) của vùng "vắng".
    pub absent_lines: Vec<(usize, usize)>,
    /// Dòng của mọi item / nhóm ngoặc chứa một vùng mà lần workspace thấy khác (lint xét cả hàm, cả khối `impl`).
    pub enclosures: Vec<(usize, usize)>,
    /// Tên trong vùng mà lần workspace thấy khác.
    pub names: BTreeSet<String>,
    /// Tên khai bởi vùng nằm trong thân `struct` / `enum` / `union` / `mod` (trường, biến thể, item): crate khác gọi
    /// được chúng.
    pub nested_declared: BTreeSet<String>,
    /// Trường khai bởi vùng trong thân `struct` / `union` (`.tên`, `S { tên … }`).
    pub nested_fields: BTreeSet<String>,
    /// Tên khai bởi vùng nằm trong thân `trait`: chỉ gọi được bằng `.tên` hay `::tên`.
    pub nested_methods: BTreeSet<String>,
    /// Item của `impl` riêng của kiểu nằm trong vùng mà lần workspace thấy khác.
    pub gated_impl_items: Vec<items::ImplItem>,
    /// Mọi item của `impl` riêng của kiểu trong file.
    pub impl_items: Vec<items::ImplItem>,
    /// Tên khai ở cấp item trong vùng mà lần workspace thấy khác.
    pub gated_declared: BTreeSet<String>,
    /// Có `pub use …::*` trong vùng mà lần workspace thấy khác (không biết tên nó đưa ra).
    pub gated_glob: bool,
    /// Có `use` riêng / `pub use` là chính vùng mà lần workspace thấy khác: nhập một trait thì gọi phương thức của nó
    /// không lộ tên trait.
    pub gated_private_use: bool,
    /// Tên mà `pub use` là chính vùng đưa ra.
    pub gated_pub_names: BTreeSet<String>,
    /// `macro_rules!` khai trong vùng mà lần workspace thấy khác (gọi bằng `tên!`).
    pub gated_macros: BTreeSet<String>,
    /// Chỗ có thể sinh mã / `impl` khác nhau mà không lộ tên (`cfg_attr(…, derive(…))`, thuộc tính lạ nhắc feature):
    /// bên gọi luôn chạy.
    pub hazards: Vec<String>,
    /// Khối `impl` ở cấp item trong vùng mà lần workspace thấy khác.
    pub gated_impls: Vec<ImplBlock>,
    pub gated_mods: BTreeSet<GatedMod>,
    /// Mọi khối `impl` của file.
    pub impl_blocks: Vec<ImplBlock>,
    /// Mọi tên khai trong file.
    pub declared: items::Declared,
    /// Tên trong câu `use` riêng / `pub use`.
    pub imports: BTreeSet<String>,
    pub shared_imports: BTreeSet<String>,
}

/// Phân tích `tokens` của một file. `whole`: cả file là một vùng (file của mô-đun khai trong vùng). `None`: ngoặc không
/// khớp — bên gọi coi như không biết (chạy bước kiểm).
pub fn analyze(tokens: &[Token], builds: &Builds, whole: Option<Kind>) -> Option<Shape> {
    let tree = Tree::new(tokens)?;
    let mut shape = Shape::default();
    let mut regions: Vec<(usize, usize, Kind)> = Vec::new();
    if let Some(kind) = whole {
        regions.push((0, tokens.len(), kind));
    }
    // Token nằm trong thuộc tính hay `cfg!(…)` đã xét: chuỗi feature ở đó không cần quy tắc dự phòng.
    let mut seen = vec![false; tokens.len()];
    for i in 0..tokens.len() {
        let (open, inner, macro_call) = match (tree.text(i), tree.text(i + 1), tree.text(i + 2)) {
            ("#", "!", "[") => (i + 2, true, false),
            ("#", "[", _) => (i + 1, false, false),
            ("cfg", "!", "(" | "[" | "{") => (i + 2, true, true),
            _ => continue,
        };
        let close = tree.close[open]?;
        seen[open..=close].iter_mut().for_each(|flag| *flag = true);
        let group = &tokens[open + 1..close];
        let found = if macro_call {
            mentions(group, builds.differing).then_some((Kind::Differs, None))
        } else {
            attribute_kind(group, builds)
        };
        let Some((kind, hazard)) = found else { continue };
        shape.hazards.extend(hazard.map(|why| format!("line {}: {why}", tokens[i].first_line)));
        let (start, end) = if inner { tree.enclosing(i) } else { (i, tree.item_end(close + 1)) };
        regions.push((start, end, kind));
    }
    for (i, token) in tokens.iter().enumerate() {
        let stray = items::string_value(&token.text).is_some_and(|v| builds.differing.contains(v));
        if !seen[i] && stray {
            let (start, end) = tree.enclosing(i);
            regions.push((start, end, Kind::Differs));
            let why =
                format!("line {}: the feature name {} outside `cfg`", token.first_line, token.text);
            shape.hazards.push(why);
        }
    }
    for &(start, end, kind) in &regions {
        let lines = tree.lines(start, end);
        match kind {
            Kind::Differs => shape.differs_lines.push(lines),
            Kind::Absent { .. } => shape.absent_lines.push(lines),
        }
        // Cả file là vùng: `use` trong đó chỉ có hiệu lực trong chính mô-đun vắng / khác ấy.
        let whole_file = whole.is_some() && start == 0 && end == tokens.len();
        region_items(&tree, start, end, kind, !whole_file, &mut shape);
        if !kind.differs() {
            continue;
        }
        let mut names = BTreeSet::new();
        items::names_of(&tokens[start..end], &mut names);
        if let Some(open) = tree.parent.get(start).copied().flatten() {
            nested_declarations(&tree, open, start, end, &mut shape);
        }
        shape.names.extend(names);
        let mut parent = tree.parent.get(start).copied().flatten();
        while let Some(open) = parent {
            let from = tree.item_start(open);
            let close = tree.close[open].unwrap_or(open);
            shape.enclosures.push((tokens[from].first_line, tokens[close].last_line));
            parent = tree.parent[open];
        }
    }
    shape.impl_blocks = items::impl_blocks(&tree, 0, tokens.len(), true);
    shape.impl_items = items::impl_items(&tree, &shape.impl_blocks);
    shape.gated_impl_items = shape
        .impl_items
        .iter()
        .filter(|item| {
            regions.iter().any(|&(s, e, kind)| kind.differs() && s <= item.at && item.at < e)
        })
        .cloned()
        .collect();
    items::declared(&tree, 0, tokens.len(), &mut shape.declared);
    (shape.imports, shape.shared_imports) = items::imports(&tree, 0, tokens.len());
    Some(shape)
}

/// Tên mà vùng `[start, end)` nằm trong nhóm mở ở `open` khai ra cho crate khác. Vùng trong thân hàm / khối lệnh
/// không khai gì gọi được từ ngoài (biến, item cục bộ).
fn nested_declarations(tree: &Tree, open: usize, start: usize, end: usize, shape: &mut Shape) {
    match tree.owner(open) {
        // Item của `impl` riêng: `Shape::gated_impl_items`; của `impl Trait for X`: tên của trait.
        Some("impl") | None => {}
        Some("trait") => {
            let mut found = items::Declared::default();
            items::declared(tree, start, end, &mut found);
            shape.nested_methods.extend(found.items);
        }
        Some(owner) => {
            let mut found = items::Declared::default();
            items::declared(tree, start, end, &mut found);
            shape.nested_declared.extend(found.items);
            shape.nested_fields.extend(found.fields);
            let into = match owner {
                "struct" | "union" => {
                    // Trường đánh số dời chỗ khi một trường trước nó vắng: mọi `.N`.
                    shape.nested_fields.extend((0..10).map(|n| format!(".{n}")));
                    &mut shape.nested_fields
                }
                "enum" => &mut shape.nested_declared,
                // Trong `mod { … }`: item và `pub use` (`region_items`) là đủ.
                _ => return,
            };
            // Trường, biến thể (`pub a: u8,`, `A(u8),`): định danh đầu tiên sau thuộc tính và `pub(…)`.
            let mut i = start;
            while i < end {
                match tree.text(i) {
                    "#" => i = tree.close.get(i + 1).copied().flatten().map_or(i + 1, |c| c + 1),
                    "pub" if tree.text(i + 1) == "(" => {
                        i = tree.close[i + 1].map_or(i + 1, |c| c + 1)
                    }
                    text => {
                        let mut found = BTreeSet::new();
                        items::add_names(text, &mut found);
                        if !found.is_empty() {
                            into.extend(found);
                            break;
                        }
                        i += 1;
                    }
                }
            }
        }
    }
}

/// Thuộc tính chỉ đổi mức lint, tài liệu hay gợi ý cho trình biên dịch: gắn khác nhau ở hai lần dựng thì chỉ chính item
/// mang nó khác (vùng "khác"), không sinh thêm mã hay `impl`.
const PLAIN_ATTRIBUTES: &[&str] = &[
    "allow",
    "warn",
    "deny",
    "forbid",
    "expect",
    "doc",
    "inline",
    "cold",
    "must_use",
    "track_caller",
];

/// Thuộc tính của workspace nhắc feature mà nghĩa đã biết: `unstable_pub(feature = …)` chỉ đổi `pub` thành `pub(crate)`
/// khi tắt feature (`crates/macros/src/unstable_pub.rs`) — tên hàm nằm trong tên cần tránh.
const KNOWN_ATTRIBUTES: &[&str] = &["unstable_pub"];

/// Loại vùng của thuộc tính có nội dung `group` (bên trong `[…]`), kèm mô tả khi thuộc tính có thể sinh mã / `impl`
/// không lộ tên (dùng ngầm: `?`, toán tử, `{:?}`, ràng buộc trait) — bên gọi khi đó luôn chạy.
fn attribute_kind(group: &[Token], builds: &Builds) -> Option<(Kind, Option<String>)> {
    let call = |name: &str| {
        group.len() >= 3
            && group[0].text == name
            && group[1].text == "("
            && group.last().is_some_and(|t| t.text == ")")
    };
    if call("cfg") {
        let predicate = &group[2..group.len() - 1];
        let release = cfg::eval(predicate, &|f| feature(builds.release, f));
        let workspace = cfg::eval(predicate, &|f| feature(builds.workspace, f));
        if release == Tri::False {
            return Some((Kind::Absent { in_workspace: workspace != Tri::False }, None));
        }
        if release != workspace || mentions(group, builds.differing) {
            return Some((Kind::Differs, None));
        }
        return None;
    }
    if !mentions(group, builds.differing) {
        return None;
    }
    if call("cfg_attr") {
        let inner = &group[2..group.len() - 1];
        let mut depth = 0i32;
        let parts: Vec<&[Token]> = inner
            .split(|t| {
                depth += match t.text.as_str() {
                    "(" | "[" | "{" => 1,
                    ")" | "]" | "}" => -1,
                    _ => 0,
                };
                t.text == "," && depth == 0
            })
            .filter(|part| !part.is_empty())
            .collect();
        let [predicate, attributes @ ..] = &parts[..] else {
            return Some((Kind::Differs, Some("an unreadable `cfg_attr`".to_owned())));
        };
        let name = |a: &&[Token]| a.first().map_or("", |t| t.text.as_str()).to_owned();
        // `cfg_attr(P, allow(…), …)` với P chắc đúng ở bản dựng binary: chỉ nới lint ở bản đó, không thể làm nó đỏ.
        let release = cfg::eval(predicate, &|f| feature(builds.release, f));
        if !attributes.is_empty()
            && attributes.iter().all(|a| name(a) == "allow")
            && release == Tri::True
        {
            return None;
        }
        let unknown: Vec<String> = attributes
            .iter()
            .map(name)
            .filter(|n| !PLAIN_ATTRIBUTES.contains(&n.as_str()))
            .collect();
        let hazard =
            (!unknown.is_empty()).then(|| format!("`cfg_attr` adds `{}`", unknown.join("`, `")));
        return Some((Kind::Differs, hazard));
    }
    // Thuộc tính khác (macro) nhắc feature: tên là đoạn cuối của đường dẫn trước `(`.
    let name = group.iter().take_while(|t| t.text != "(").last().map_or("", |t| t.text.as_str());
    let hazard =
        (!KNOWN_ATTRIBUTES.contains(&name)).then(|| format!("attribute `{name}` names a feature"));
    Some((Kind::Differs, hazard))
}

/// Tên các `mod y { … }` chứa token `i`, từ ngoài vào; `None` khi có nhóm không phải mô-đun (thân hàm…).
fn inline_path(tree: &Tree, i: usize) -> Option<Vec<String>> {
    let mut path = Vec::new();
    let mut parent = tree.parent[i];
    while let Some(open) = parent {
        let name = open.checked_sub(1).filter(|&n| tree.text(n.saturating_sub(1)) == "mod")?;
        path.push(tree.text(name).to_owned());
        parent = tree.parent[open];
    }
    path.reverse();
    Some(path)
}

/// Feature `f` bật ở mọi bản dựng trong `sets`, ở không bản nào, hay chỉ vài bản.
fn feature(sets: &[BTreeSet<String>], f: &str) -> Tri {
    match (sets.iter().all(|set| set.contains(f)), sets.iter().any(|set| set.contains(f))) {
        (true, true) => Tri::True,
        (_, false) => Tri::False,
        _ => Tri::Unknown,
    }
}

/// Nhóm token có `feature = "<f>"` với `f` thuộc `features`.
fn mentions(group: &[Token], features: &BTreeSet<String>) -> bool {
    group.windows(3).any(|w| {
        w[0].text == "feature"
            && w[1].text == "="
            && items::string_value(&w[2].text).is_some_and(|value| features.contains(value))
    })
}

/// `mod x;` trong vùng `[start, end)` (ở cấp của vùng và trong `mod y { … }` của nó), và — với vùng lần workspace
/// thấy khác — tên khai ở cấp item và khối `impl`. `scope`: vùng nằm trong mô-đun có mã thường (không phải cả mô-đun
/// là vùng): `use` của nó đổi tên thấy được ở mã thường quanh nó.
fn region_items(tree: &Tree, start: usize, end: usize, kind: Kind, scope: bool, shape: &mut Shape) {
    let Some(depth) = tree.parent.get(start).copied() else { return };
    let path_of = |from: usize, to: usize| {
        (from..to)
            .find(|&i| tree.text(i) == "path" && tree.text(i + 1) == "=")
            .map(|i| tree.text(i + 2))
    };
    let in_impl = depth.is_some_and(|open| tree.owner(open) == Some("impl"));
    let mut item = start;
    for i in start..end {
        if tree.parent[i] != depth {
            continue;
        }
        let name = tree.text(i + 1).to_owned();
        match tree.text(i) {
            ";" | "}" => item = i + 1,
            "mod" if tree.text(i + 2) == ";" => {
                let location = match (path_of(item, i), inline_path(tree, i)) {
                    (None, Some(inline)) => Location::Conventional(inline),
                    (Some(path), Some(inline)) if inline.is_empty() => {
                        Location::Path(path.trim_matches('"').to_owned())
                    }
                    _ => Location::Unknown,
                };
                shape.gated_mods.insert(GatedMod { name, location, kind });
            }
            "mod" if tree.text(i + 2) == "{" => {
                if let Some(close) = tree.close[i + 2] {
                    region_items(tree, i + 3, close, kind, false, shape);
                }
            }
            _ => {}
        }
        if kind.differs() {
            match tree.text(i) {
                // Item của `impl` (gọi bằng `.tên` / `Kiểu::tên`): `Shape::gated_impl_items`.
                "fn" | "type" | "const" if in_impl => {}
                "fn" | "struct" | "enum" | "trait" | "type" | "const" | "static" | "union"
                | "mod" => items::add_names(tree.text(i + 1), &mut shape.gated_declared),
                "macro_rules" if tree.text(i + 1) == "!" => {
                    items::add_names(tree.text(i + 2), &mut shape.gated_macros);
                }
                "use" if !(i > start && matches!(tree.text(i - 1), "pub" | ")")) => {
                    shape.gated_private_use |= scope;
                }
                // `use` riêng chỉ có hiệu lực trong mô-đun của nó (luật `local` của bên gọi); `pub use` đưa tên ra ngoài.
                "use" if i > start && matches!(tree.text(i - 1), "pub" | ")") => {
                    let stop = tree.item_end(i + 1).min(end);
                    let (names, glob) = items::introduced(&tree.tokens[i..stop]);
                    if scope {
                        shape.gated_pub_names.extend(names.iter().cloned());
                    }
                    shape.gated_declared.extend(names);
                    shape.gated_glob |= glob;
                }
                _ => {}
            }
        }
    }
    if kind.differs() {
        shape.gated_impls.extend(items::impl_blocks(tree, start, end, false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rust_tokens::spanned;

    fn shape(source: &str) -> Shape {
        let release = [BTreeSet::from(["unstable".to_owned()])];
        let workspace = [BTreeSet::from(["unstable".to_owned(), "testing".to_owned()])];
        let differing = BTreeSet::from(["testing".to_owned()]);
        let builds = Builds { release: &release, workspace: &workspace, differing: &differing };
        analyze(&spanned(source).unwrap(), &builds, None).unwrap()
    }

    #[test]
    fn item_cfg_feature_chi_workspace_la_vung_vang_ten_trong_do_can_tranh() {
        let found = shape(
            "fn a() { helper() }\n\
             /// Chỉ test kit.\n\
             #[cfg(feature = \"testing\")]\n\
             pub fn b() -> u32 {\n    helper() + LIMIT\n}\n\
             fn c() {}\n",
        );
        assert_eq!(found.absent_lines, [(2, 6)]);
        assert!(found.differs_lines.is_empty());
        assert!(found.names.contains("helper") && found.names.contains("LIMIT"));
        assert!(found.names.contains("b") && !found.names.contains("a"));
        assert!(!found.names.contains("c") && !found.names.contains("fn"));
        assert!(found.gated_declared.contains("b") && !found.gated_declared.contains("helper"));
        assert!(found.enclosures.is_empty());
    }

    #[test]
    fn cfg_test_va_feature_khong_ai_bat_vang_ca_hai_ben_khong_co_ten() {
        let found = shape(
            "#[cfg(feature = \"bench\")]\nfn a() { x() }\n#[cfg(test)]\nmod tests { fn t() { y() } }\n\
             #[cfg(feature = \"unstable\")]\nfn u() {}\n",
        );
        assert_eq!(found.absent_lines, [(1, 2), (3, 4)]);
        assert!(found.names.is_empty() && found.differs_lines.is_empty());
    }

    #[test]
    fn not_cfg_attr_unstable_pub_va_cau_lenh_trong_ham_la_vung_khac() {
        let found = shape(
            "impl Store {\n\
             #[unstable_pub(feature = \"testing\")]\n\
             pub fn raw(&self) -> Raw { Raw }\n\
             fn other(&self) {}\n\
             }\n\
             #[cfg_attr(feature = \"testing\", allow(dead_code))]\n\
             fn only_release() {}\n\
             fn run() {\n    let x = 1;\n    #[cfg(not(feature = \"testing\"))]\n    audit(x);\n    done();\n}\n",
        );
        assert_eq!(found.differs_lines, [(2, 3), (6, 7), (10, 11)]);
        assert!(found.names.contains("raw") && found.names.contains("Raw"));
        let raw: Vec<_> =
            found.gated_impl_items.iter().map(|item| (item.name.as_str(), item.has_self)).collect();
        assert_eq!(raw, [("raw", true)]);
        // Câu lệnh trong thân hàm không khai gì cho crate khác.
        assert!(!found.nested_declared.contains("audit") && found.nested_declared.is_empty());
        assert!(found.names.contains("only_release") && found.names.contains("audit"));
        assert!(!found.names.contains("other") && !found.names.contains("done"));
        // Khối `impl Store` và hàm `run` chứa vùng: cả hai là "vỏ".
        assert!(found.enclosures.contains(&(1, 5)), "{:?}", found.enclosures);
        assert!(found.enclosures.contains(&(8, 13)), "{:?}", found.enclosures);
    }

    #[test]
    fn cfg_attr_chi_noi_lint_o_ban_binary_khong_phai_vung() {
        let found = shape(
            "#[cfg_attr(not(feature = \"testing\"), allow(dead_code, unreachable_pub))]\npub mod rows;\n\
             #[cfg_attr(not(feature = \"testing\"), deny(dead_code))]\nfn a() {}\n",
        );
        assert_eq!(found.differs_lines, [(3, 4)]);
        assert!(found.gated_mods.is_empty());
    }

    #[test]
    fn inner_attribute_cfg_macro_va_chuoi_feature_lac_cho_ca_nhom() {
        let file = shape("#![cfg(feature = \"testing\")]\nfn a() { b() }\n");
        assert!(file.names.contains("a") && file.names.contains("b"));
        let call =
            shape("fn a() {\n    if cfg!(feature = \"testing\") { b() }\n    c()\n}\nfn d() {}\n");
        assert!(call.names.contains("c") && call.names.contains("a") && !call.names.contains("d"));
        assert_eq!(call.differs_lines, [(1, 4)]);
        let stray = shape("fn a() {\n    gate!(\"testing\", b);\n}\nfn d() {}\n");
        assert!(stray.names.contains("b") && !stray.names.contains("d"));
    }

    #[test]
    fn mod_trong_vung_va_impl_sau_feature() {
        let found = shape(
            "#[cfg(feature = \"testing\")]\nmod testing;\n#[cfg(test)]\nmod tests;\n\
             mod outer {\n#[cfg(feature = \"testing\")]\nmod inner;\n}\n\
             #[cfg(feature = \"testing\")]\n#[path = \"x/raw_io.rs\"]\nmod raw;\n\
             #[cfg(feature = \"testing\")]\n\
             impl From<Raw> for Error { fn from(raw: Raw) -> Self { todo!(\"{raw}\") } }\n\
             #[cfg(feature = \"testing\")]\nimpl Store { fn peek(&self) {} }\n",
        );
        let ws = Kind::Absent { in_workspace: true };
        let test = Kind::Absent { in_workspace: false };
        let expected = [
            GatedMod {
                name: "inner".to_owned(),
                location: Location::Conventional(vec!["outer".to_owned()]),
                kind: ws,
            },
            GatedMod {
                name: "raw".to_owned(),
                location: Location::Path("x/raw_io.rs".to_owned()),
                kind: ws,
            },
            GatedMod {
                name: "testing".to_owned(),
                location: Location::Conventional(Vec::new()),
                kind: ws,
            },
            GatedMod {
                name: "tests".to_owned(),
                location: Location::Conventional(Vec::new()),
                kind: test,
            },
        ];
        assert_eq!(found.gated_mods, expected.into_iter().collect());
        let traits: Vec<&ImplBlock> = found.gated_impls.iter().filter(|b| b.of_trait).collect();
        assert_eq!(traits.len(), 1);
        assert!(traits[0].self_names.contains("Error"));
        assert!(found.gated_impl_items.iter().any(|item| item.name == "peek" && item.has_self));
        assert!(found.gated_impl_items.iter().all(|item| item.name != "from"));
        assert!(found.names.contains("raw"));
    }

    #[test]
    fn ten_long_trong_item_tach_rieng() {
        let found = shape(
            "#[cfg(feature = \"testing\")]\npub fn top() { inner() }\npub struct S {\n    \
             #[cfg(feature = \"testing\")]\n    pub field: u8,\n}\n",
        );
        assert!(found.nested_fields.contains("field") && !found.nested_fields.contains("inner"));
        assert!(found.gated_declared.contains("top") && found.declared.fields.contains("field"));
    }

    #[test]
    fn ngoac_khong_khop_thi_khong_biet() {
        let none: [BTreeSet<String>; 0] = [];
        let builds = Builds { release: &none, workspace: &none, differing: &BTreeSet::new() };
        assert!(analyze(&spanned("fn a() { (}").unwrap(), &builds, None).is_none());
    }
}
