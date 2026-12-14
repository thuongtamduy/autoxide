//! Vùng mã của một file mà hai lần dựng (binary / workspace) thấy khác nhau (xem đầu `release_clippy.rs`):
//! - **vắng**: `#[cfg(P)]` (hay `#![cfg(P)]`) với `P` chắc chắn sai ở bản dựng binary — `test`,
//!   `feature = "testing"` của kernel, feature không ai bật… Bản dựng binary không bao giờ thấy mã trong đó;
//! - **khác**: có ở bản dựng binary nhưng có thể khác lần workspace — `#[cfg(P)]` mà giá trị ở hai lần dựng có thể khác
//!   (`not(feature = "testing")`), thuộc tính khác nhắc feature khác nhau (`cfg_attr`, `unstable_pub(feature = …)`),
//!   `cfg!(…)` và mọi chỗ khác nhắc chuỗi tên feature đó (cả nhóm ngoặc chứa nó).
//!
//! Bảo thủ: không xác định được thì vùng "vắng" hẹp lại, vùng "khác" rộng ra (thừa chỉ làm gate chạy bước kiểm).

use std::collections::BTreeSet;

use super::cfg::{self, Tri};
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
    /// Bản dựng binary không có.
    Absent,
    /// Có ở bản dựng binary, có thể khác lần workspace.
    Differs,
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
    /// Không biết chắc (`#[path]` trong mô-đun lồng, khai trong thân hàm): bên gọi không bao giờ coi file nào là
    /// "vắng" nhờ nó.
    Unknown,
}

/// Kết quả phân tích một file.
#[derive(Debug, Default)]
pub struct Shape {
    /// Dòng (đầu, cuối) của vùng "khác", gồm comment / tài liệu ngay trước nó.
    pub differs_lines: Vec<(usize, usize)>,
    /// Dòng (đầu, cuối) của vùng "vắng", và vị trí token `[đầu, cuối)` của nó: một dòng chỉ "vắng" khi mọi token trên
    /// nó vắng (`let a = 1; #[cfg(test)] let b = 2;` trên một dòng).
    pub absent_lines: Vec<(usize, usize)>,
    pub absent_tokens: Vec<(usize, usize)>,
    pub gated_mods: BTreeSet<GatedMod>,
    /// `mod x;` ngoài mọi vùng "vắng" (bản binary có): file nó trỏ tới không bao giờ "vắng".
    pub plain_mods: BTreeSet<(String, Location)>,
}

/// Phân tích `tokens` của một file. `whole`: cả file là một vùng (file của mô-đun khai trong vùng). `None`: ngoặc không
/// khớp — bên gọi coi như không biết (chạy bước kiểm).
pub fn analyze(tokens: &[Token], builds: &Builds, whole: Option<Kind>) -> Option<Shape> {
    let tree = Tree::new(tokens)?;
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
        let kind = if macro_call {
            mentions(group, builds.differing).then_some(Kind::Differs)
        } else {
            attribute_kind(group, builds)
        };
        let Some(kind) = kind else { continue };
        // Trong lời gọi macro hay thân `macro_rules!`, thuộc tính chỉ là dữ liệu: macro có thể bỏ hay đặt nó chỗ khác.
        if kind == Kind::Absent && in_macro(&tree, i) {
            continue;
        }
        let (start, end) = if inner { tree.enclosing(i) } else { (i, tree.item_end(close + 1)) };
        regions.push((start, end, kind));
    }
    for (i, token) in tokens.iter().enumerate() {
        let stray = string_value(&token.text).is_some_and(|v| builds.differing.contains(v));
        if !seen[i] && stray {
            let (start, end) = tree.enclosing(i);
            regions.push((start, end, Kind::Differs));
        }
    }
    let mut shape = Shape::default();
    for &(start, end, kind) in &regions {
        let lines = tree.lines(start, end);
        match kind {
            Kind::Differs => shape.differs_lines.push(lines),
            Kind::Absent => {
                shape.absent_lines.push(lines);
                shape.absent_tokens.push((start, end));
            }
        }
        region_mods(&tree, start, end, kind, &mut shape);
    }
    for i in (0..tokens.len()).filter(|&i| tree.text(i) == "mod" && tree.text(i + 2) == ";") {
        if !shape.absent_tokens.iter().any(|&(a, b)| a <= i && i < b) {
            let location = location(&tree, tree.item_start(i), i);
            shape.plain_mods.insert((tree.text(i + 1).to_owned(), location));
        }
    }
    Some(shape)
}

/// Loại vùng của thuộc tính có nội dung `group` (bên trong `[…]`).
fn attribute_kind(group: &[Token], builds: &Builds) -> Option<Kind> {
    let call = |name: &str| {
        group.len() >= 3
            && group[0].text == name
            && group[1].text == "("
            && group.last().is_some_and(|t| t.text == ")")
    };
    if call("cfg") {
        let predicate = &group[2..group.len() - 1];
        let release = cfg::eval(predicate, &|f| feature(builds.release, f));
        if release == Tri::False {
            return Some(Kind::Absent);
        }
        let workspace = cfg::eval(predicate, &|f| feature(builds.workspace, f));
        if release != workspace || mentions(group, builds.differing) {
            return Some(Kind::Differs);
        }
        return None;
    }
    mentions(group, builds.differing).then_some(Kind::Differs)
}

/// Token `i` nằm trong nhóm ngoặc của một lời gọi macro (`tên!(…)`, `tên! { … }`) hay thân `macro_rules!`.
fn in_macro(tree: &Tree, i: usize) -> bool {
    let mut parent = tree.parent[i];
    while let Some(open) = parent {
        let before = |back: usize| open.checked_sub(back).map_or("", |j| tree.text(j));
        if before(1) == "!" || (before(2) == "!" && before(3) == "macro_rules") {
            return true;
        }
        parent = tree.parent[open];
    }
    false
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
            && string_value(&w[2].text).is_some_and(|value| features.contains(value))
    })
}

/// Nội dung của chuỗi thường hay chuỗi thô (`"x"`, `r#"x"#`); `None` với token khác.
fn string_value(token: &str) -> Option<&str> {
    let body = token.trim_start_matches(['r', 'b', 'c']).trim_matches('#');
    body.strip_prefix('"')?.strip_suffix('"')
}

/// `mod x;` trong vùng `[start, end)`, ở cấp của vùng và trong `mod y { … }` của nó.
fn region_mods(tree: &Tree, start: usize, end: usize, kind: Kind, shape: &mut Shape) {
    let Some(depth) = tree.parent.get(start).copied() else { return };
    let mut item = start;
    for i in (start..end).filter(|&i| tree.parent[i] == depth) {
        match tree.text(i) {
            ";" | "}" => item = i + 1,
            "mod" if tree.text(i + 2) == ";" => {
                let location = location(tree, item, i);
                shape.gated_mods.insert(GatedMod {
                    name: tree.text(i + 1).to_owned(),
                    location,
                    kind,
                });
            }
            "mod" if tree.text(i + 2) == "{" => {
                if let Some(close) = tree.close[i + 2] {
                    region_mods(tree, i + 3, close, kind, shape);
                }
            }
            _ => {}
        }
    }
}

/// Chỗ file của `mod x;` ở token `at`, thuộc tính của nó bắt đầu từ token `item`.
fn location(tree: &Tree, item: usize, at: usize) -> Location {
    let path = (item..at)
        .find(|&i| tree.text(i) == "path" && tree.text(i + 1) == "=")
        .map(|i| tree.text(i + 2));
    match (path, inline_path(tree, at)) {
        (None, Some(inline)) => Location::Conventional(inline),
        (Some(path), Some(inline)) if inline.is_empty() => {
            Location::Path(path.trim_matches('"').to_owned())
        }
        _ => Location::Unknown,
    }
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
    fn cfg_sai_o_ban_binary_la_vung_vang() {
        let found = shape(
            "fn a() { helper() }\n\
             /// Chỉ test kit.\n\
             #[cfg(feature = \"testing\")]\n\
             pub fn b<A: Copy, B>() -> u32 {\n    helper()\n}\n\
             #[cfg(test)]\nmod tests { fn t() {} }\n\
             #[cfg(any(test, feature = \"bench\"))]\nfn bench() {}\n\
             #[cfg(feature = \"unstable\")]\nfn u() {}\n",
        );
        // Comment tài liệu ngay trước thuộc tính thuộc vùng. Dấu phẩy trong generic cắt vùng sớm (`fn b<A: Copy,`):
        // ngắn hơn item thì chỉ làm gate chạy nhiều hơn.
        assert_eq!(found.absent_lines, [(2, 4), (7, 8), (9, 10)]);
        assert!(found.differs_lines.is_empty());
    }

    #[test]
    fn not_cfg_attr_unstable_pub_cfg_macro_va_chuoi_feature_la_vung_khac() {
        let found = shape(
            "impl Store {\n\
             #[unstable_pub(feature = \"testing\")]\n\
             pub fn raw(&self) -> Raw { Raw }\n\
             fn other(&self) {}\n\
             }\n\
             #[cfg_attr(feature = \"testing\", allow(dead_code))]\n\
             fn a() {}\n\
             fn run() {\n    let x = 1;\n    #[cfg(not(feature = \"testing\"))]\n    audit(x);\n    done();\n}\n\
             fn c() {\n    if cfg!(feature = \"testing\") { b() }\n}\n\
             fn d() {\n    gate!(\"testing\", b);\n}\n",
        );
        assert_eq!(found.differs_lines, [(2, 3), (6, 7), (10, 11), (14, 16), (18, 18)]);
        assert!(found.absent_lines.is_empty());
    }

    #[test]
    fn cfg_trong_loi_goi_macro_khong_la_vung_vang() {
        let found = shape(
            "const X: u8 = ignore!(#[cfg(feature = \"testing\")] {\n    5\n});\n\
             macro_rules! m { ($i:item $j:item) => { #[cfg(test)] $i $j }; }\n",
        );
        assert!(found.absent_lines.is_empty(), "{:?}", found.absent_lines);
    }

    #[test]
    fn inner_attribute_va_mod_trong_vung() {
        let file = shape("#![cfg(test)]\nfn a() { b() }\n");
        assert_eq!(file.absent_lines, [(1, 2)]);
        let found = shape(
            "#[cfg(feature = \"testing\")]\nmod testing;\n#[cfg(test)]\n#[path = \"x/raw_io.rs\"]\nmod raw;\n\
             mod outer {\n#[cfg(test)]\nmod inner;\n}\nfn f() {\n#[cfg(test)]\nmod local;\n}\n",
        );
        let mods: Vec<(&str, &Location)> =
            found.gated_mods.iter().map(|m| (m.name.as_str(), &m.location)).collect();
        assert_eq!(
            mods,
            [
                ("inner", &Location::Conventional(vec!["outer".to_owned()])),
                ("local", &Location::Unknown),
                ("raw", &Location::Path("x/raw_io.rs".to_owned())),
                ("testing", &Location::Conventional(Vec::new())),
            ]
        );
    }

    #[test]
    fn ngoac_khong_khop_thi_khong_biet() {
        let none: [BTreeSet<String>; 0] = [];
        let builds = Builds { release: &none, workspace: &none, differing: &BTreeSet::new() };
        assert!(analyze(&spanned("fn a() { (}").unwrap(), &builds, None).is_none());
    }
}
