//! Quyết định của `release-clippy --needed-since`: bản dựng binary có thấy dòng mã nào đổi không. Lý lẽ ở đầu
//! `release_clippy.rs`; ở đây là cách làm.

use std::collections::{BTreeMap, BTreeSet};

use super::gated::{self, Builds, GatedMod, Kind, Location, Shape};
use super::lines;
use crate::affected::{Affected, touched};
use crate::rust_tokens::{Token, lex, spanned};
use crate::workspace::Workspace;

/// Một crate trong workspace thuộc bản dựng binary.
#[derive(Debug, Clone, Default)]
pub struct Crate {
    pub name: String,
    /// Thư mục, tương đối so với gốc repo.
    pub dir: String,
    pub proc_macro: bool,
    /// Bộ feature của từng bản dựng phía đích của crate, ở bản dựng binary và ở lần workspace.
    pub release: Vec<BTreeSet<String>>,
    pub workspace: Vec<BTreeSet<String>>,
    /// Feature không bật ở mọi bản dựng (hai lần dựng); rỗng: như nhau.
    pub differing: BTreeSet<String>,
}

impl Crate {
    fn builds(&self) -> Builds<'_> {
        Builds { release: &self.release, workspace: &self.workspace, differing: &self.differing }
    }
}

/// Đọc mã nguồn (tách riêng để test không cần repo thật).
pub trait Sources {
    /// File `.rs` của crate (trừ `tests/`, `benches/`, `examples/` ở gốc crate), đường dẫn tương đối so với gốc repo.
    fn files(&self, krate: &Crate) -> Vec<String>;
    /// Nội dung hiện tại của file.
    fn read(&self, path: &str) -> Option<String>;
    /// Bản ở mốc của một file đã đổi; `None` khi không có (file mới).
    fn base(&self, path: &str) -> Option<String>;
}

/// Thư mục con chỉ dựng thành chương trình test / ví dụ, không vào bản dựng binary.
const TEST_DIRS: [&str; 3] = ["tests/", "benches/", "examples/"];

/// `(cần chạy, lý do)`.
pub fn needed(
    workspace: &Workspace,
    changed: &[String],
    crates: &[Crate],
    sources: &dyn Sources,
) -> (bool, String) {
    match decide(workspace, changed, crates, sources) {
        Ok(why) => (false, why),
        Err(why) => (true, why),
    }
}

/// `Ok(lý do bỏ)`, `Err(lý do chạy)`.
fn decide(
    workspace: &Workspace,
    changed: &[String],
    crates: &[Crate],
    sources: &dyn Sources,
) -> Result<String, String> {
    // Clippy đọc `clippy.toml` từ thư mục crate trở lên: đổi thì lint của mọi bản dựng có thể đổi.
    if let Some(file) = changed.iter().find(|f| f.ends_with("clippy.toml")) {
        return Err(format!("{file}: clippy configuration changed"));
    }
    if matches!(touched(workspace, changed, false), Affected::All) {
        return Err("shared build files changed (Cargo.toml, Cargo.lock, toolchain, clippy.toml…)"
            .to_owned());
    }
    let members: BTreeMap<&str, &Crate> = crates.iter().map(|c| (c.name.as_str(), c)).collect();
    let texts = Texts::read(crates, sources)?;
    let mut candidates: Vec<(&str, &Crate)> = Vec::new();
    for file in changed {
        let Affected::Crates(hits) = touched(workspace, std::slice::from_ref(file), false) else {
            return Err(format!("{file}: shared build file changed"));
        };
        for owner in hits.iter().filter_map(|name| members.get(name.as_str())) {
            if classify(file, owner, &texts)? {
                candidates.push((file, owner));
            }
        }
    }
    let mut scans: BTreeMap<&str, Mods> = BTreeMap::new();
    for (_, owner) in &candidates {
        if !scans.contains_key(owner.name.as_str()) {
            scans.insert(&owner.name, Mods::scan(owner, &texts, changed, sources)?);
        }
    }
    let mut checked = BTreeSet::new();
    for (file, owner) in &candidates {
        let whole = scans[owner.name.as_str()].kind_of(file);
        // File của mô-đun bản dựng binary không có (`#[cfg(test)] mod x;`…): không cần xem.
        if whole == Some(Kind::Absent) {
            continue;
        }
        check(file, owner, whole, sources).map_err(|why| format!("{file}: {why}"))?;
        checked.insert(*file);
    }
    if checked.is_empty() {
        return Ok("no Rust file of the binary build changed (only tests, test-only modules, benches, examples, \
                   embedded data, or crates the binary does not use)"
            .to_owned());
    }
    Ok(format!(
        "{} change only comments, whitespace or code the binary build does not compile; CI still runs this step",
        checked.into_iter().collect::<Vec<_>>().join(", ")
    ))
}

/// `Ok(true)`: file Rust của bản dựng binary, cần so chi tiết; `Ok(false)`: không vào bản dựng đó, hay chỉ là dữ liệu.
fn classify(file: &str, owner: &Crate, texts: &Texts) -> Result<bool, String> {
    let rust = file.ends_with(".rs");
    let Some(inner) = file.strip_prefix(&format!("{}/", owner.dir)) else {
        // File ngoài thư mục crate được nhúng bằng `include_str!` / `include_bytes!`.
        return if rust || !owner.differing.is_empty() {
            Err(format!("{file}: embedded by {}", owner.name))
        } else {
            Ok(false)
        };
    };
    if TEST_DIRS.iter().any(|dir| inner.starts_with(dir)) {
        // Mã của crate nhúng được file ở đó (`#[path = "../tests/…"]`, `include!`): khi đó chạy.
        if texts.code_include || texts.path_up {
            return Err(format!(
                "{file}: may be pulled into {} by `#[path]` or `include!`",
                owner.name
            ));
        }
        return Ok(false);
    }
    if inner == "build.rs" || inner == "Cargo.toml" {
        return Err(format!("{file}: build file of {} changed", owner.name));
    }
    if owner.proc_macro {
        return Err(format!(
            "{file}: {} is a proc-macro crate (it writes code into other crates)",
            owner.name
        ));
    }
    if rust {
        return Ok(true);
    }
    // Dữ liệu (`include_str!`: bản dịch, JSON…): hằng chuỗi, mã dùng nó như nhau ở hai lần dựng — trừ ở crate có feature
    // khác (mã chỉ bản binary có, vd `const` kiểm cỡ dữ liệu, có thể đỏ riêng) và khi có `include!` (nhúng MÃ Rust).
    if !owner.differing.is_empty() {
        return Err(format!(
            "{file}: data of {}, whose features differ between the two builds",
            owner.name
        ));
    }
    if texts.code_include {
        return Err(format!(
            "{file}: non-Rust file, and the binary build uses `include!` (code from a file)"
        ));
    }
    Ok(false)
}

/// `Ok` khi bản dựng binary không thấy dòng mã nào của `file` đổi; `Err(lý do)`. `whole`: loại vùng của cả file (file
/// của mô-đun khai trong vùng "khác").
fn check(
    file: &str,
    owner: &Crate,
    whole: Option<Kind>,
    sources: &dyn Sources,
) -> Result<(), String> {
    let old = sources.base(file).unwrap_or_default();
    let new = sources.read(file).unwrap_or_default();
    let builds = owner.builds();
    let side = |text: &str| -> Result<Side, String> {
        let (tokens, blocks) = lex(text).ok_or("cannot split into tokens")?;
        let shape = gated::analyze(&tokens, &builds, whole).ok_or("unbalanced brackets")?;
        Ok(Side::new(text, &tokens, &blocks, &shape))
    };
    let (old_side, new_side) = (side(&old)?, side(&new)?);
    // Khoá của dòng: chữ cùng trạng thái. Dòng giữ nguyên chữ mà vào / ra vùng (thêm / bỏ `#[cfg]`, dời ngoặc) thành dòng
    // đổi ở cả hai bản.
    let keyed = |text: &str, side: &Side| -> Vec<((bool, bool), String)> {
        text.lines().enumerate().map(|(i, line)| (side.status(i + 1), line.to_owned())).collect()
    };
    let diff = lines::diff(&keyed(&old, &old_side), &keyed(&new, &new_side));
    for (side, changed) in [(&old_side, &diff.old_changed), (&new_side, &diff.new_changed)] {
        for &line in changed {
            let (absent, differs) = side.status(line);
            if differs {
                return Err(format!(
                    "line {line} changes code or docs the two builds see differently"
                ));
            }
            if !absent && !side.plain.contains(&line) {
                return Err(format!("line {line} changes code the binary build compiles"));
            }
        }
    }
    Ok(())
}

/// Một bản (ở mốc hay hiện tại) của file: dòng nào bản binary không thấy, dòng nào hai lần dựng thấy khác, dòng nào
/// không vào bản dựng nào.
struct Side {
    /// Dòng mà mọi token trên đó nằm trong vùng "vắng" (dòng không token: nằm trong dòng của vùng).
    absent: BTreeSet<usize>,
    /// Dòng nằm trong vùng "khác".
    differs: BTreeSet<usize>,
    /// Dòng trống hay chỉ có comment thường (`//`, không phải `///` / `//!`, ngoài comment khối).
    plain: BTreeSet<usize>,
}

impl Side {
    fn new(text: &str, tokens: &[Token], blocks: &[(usize, usize)], shape: &Shape) -> Side {
        let count = text.lines().count();
        // Theo dòng: có token không, có token ngoài vùng "vắng" không.
        let mut visible = vec![false; count + 2];
        let mut any = vec![false; count + 2];
        for (i, token) in tokens.iter().enumerate() {
            let hidden = shape.absent_tokens.iter().any(|&(a, b)| a <= i && i < b);
            for line in token.first_line..=token.last_line.min(count + 1) {
                any[line] = true;
                visible[line] |= !hidden;
            }
        }
        let mut side =
            Side { absent: BTreeSet::new(), differs: BTreeSet::new(), plain: BTreeSet::new() };
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            // Tài liệu của mô-đun chứa (`//!`, `/*!`) ngay trước item vắng không thuộc item đó; dòng trong comment khối
            // không bao giờ "vắng" (có thể là `/*! … */`).
            let inner_doc =
                raw.trim_start().starts_with("//!") || raw.trim_start().starts_with("/*!");
            let absent = if any[line] {
                !visible[line]
            } else {
                inside(&shape.absent_lines, line) && !inner_doc && !inside(blocks, line)
            };
            if absent {
                side.absent.insert(line);
            }
            if inside(&shape.differs_lines, line) {
                side.differs.insert(line);
            }
            // Comment tài liệu (`///`, `//!`, `/** … */`) là thuộc tính: tính là mã.
            let trimmed = raw.trim();
            let comment = trimmed.starts_with("//")
                && (!(trimmed.starts_with("///") || trimmed.starts_with("//!"))
                    || trimmed.starts_with("////"));
            if !any[line] && !inside(blocks, line) && (trimmed.is_empty() || comment) {
                side.plain.insert(line);
            }
        }
        side
    }

    /// (vắng, khác) của dòng `line`.
    fn status(&self, line: usize) -> (bool, bool) {
        (self.absent.contains(&line), self.differs.contains(&line))
    }
}

fn inside(ranges: &[(usize, usize)], line: usize) -> bool {
    ranges.iter().any(|&(a, b)| a <= line && line <= b)
}

/// Mã hiện tại của mọi file `.rs` của các crate.
struct Texts {
    files: BTreeMap<String, Vec<(String, String)>>,
    /// Có `include!` (nhúng MÃ Rust từ file).
    code_include: bool,
    /// Có `#[path = "../…"]`: mô-đun lấy file ngoài `src/`.
    path_up: bool,
}

impl Texts {
    fn read(crates: &[Crate], sources: &dyn Sources) -> Result<Texts, String> {
        let mut files = BTreeMap::new();
        for krate in crates {
            let mut texts = Vec::new();
            for file in sources.files(krate) {
                let text = sources.read(&file).ok_or_else(|| format!("cannot read {file}"))?;
                texts.push((file, text));
            }
            files.insert(krate.name.clone(), texts);
        }
        let all = || files.values().flatten().map(|(_, text)| text);
        let code_include =
            all().any(|text| text.contains("include!(") || text.contains("include! ("));
        // Thừa cũng được: mọi `path` đứng trước `"..` (vài kiểu khoảng trắng).
        let path_up = all().any(|text| {
            text.match_indices("path").any(|(at, _)| {
                text[at + 4..]
                    .trim_start()
                    .strip_prefix('=')
                    .is_some_and(|rest| rest.trim_start().starts_with("\".."))
            })
        });
        Ok(Texts { files, code_include, path_up })
    }
}

/// File của các mô-đun khai trong một vùng, với loại vùng.
#[derive(Debug, Default, PartialEq, Eq)]
struct Mods {
    /// Đường dẫn bỏ `.rs`: file `<p>.rs` và mọi file dưới `<p>/`.
    prefixes: BTreeMap<String, Kind>,
    /// File đúng đường dẫn (`#[path]`).
    exact: BTreeMap<String, Kind>,
    /// Tên: mọi file tên `<tên>.rs` hay dưới thư mục `<tên>`, khi không biết chỗ. Luôn coi là vùng "khác" (không bao
    /// giờ bỏ qua file nhờ nó: có thể trùng tên file thường).
    names: BTreeSet<String>,
    /// Chỗ mà một `mod x;` bản binary có trỏ tới (đường dẫn bỏ `.rs`; hay tên khi không biết chỗ): file ở đó không bao
    /// giờ "vắng", dù một khai báo trong `cfg` cũng trỏ tới nó.
    plain: BTreeSet<String>,
    plain_names: BTreeSet<String>,
}

impl Mods {
    /// Mô-đun trong vùng của crate: phân tích mọi file (bản hiện tại, cộng bản ở mốc của file đã đổi — khai báo bị xoá
    /// vẫn tính), lặp tới khi không thêm mô-đun nào.
    fn scan(
        krate: &Crate,
        texts: &Texts,
        changed: &[String],
        sources: &dyn Sources,
    ) -> Result<Mods, String> {
        let mut all: Vec<(String, Vec<Token>)> = Vec::new();
        let current = texts.files.get(&krate.name).map(Vec::as_slice).unwrap_or_default();
        let old = changed
            .iter()
            .filter(|file| file.starts_with(&format!("{}/", krate.dir)) && file.ends_with(".rs"))
            .filter_map(|file| Some((file.clone(), sources.base(file)?)));
        for (file, text) in current.iter().cloned().chain(old) {
            let tokens =
                spanned(&text).ok_or_else(|| format!("{file}: cannot split into tokens"))?;
            all.push((file, tokens));
        }
        let builds = krate.builds();
        let mut mods = Mods::default();
        loop {
            let mut shapes = Vec::new();
            for (file, tokens) in &all {
                let shape = gated::analyze(tokens, &builds, mods.kind_of(file))
                    .ok_or_else(|| format!("{file}: unbalanced brackets"))?;
                shapes.push((file.clone(), shape));
            }
            let found = Mods::of(&shapes);
            if found == mods {
                return Ok(mods);
            }
            mods = found;
        }
    }

    /// `mod x;` ở `a/lib.rs`, `a/main.rs`, `a/mod.rs` là `a/x`; ở `a/b.rs` là `a/b/x`; `#[path = "p"]` ở `a/b.rs` là
    /// `a/p`.
    fn of(shapes: &[(String, Shape)]) -> Mods {
        let mut mods = Mods::default();
        let add = |map: &mut BTreeMap<String, Kind>, key: String, kind: Kind| {
            let entry = map.entry(key).or_insert(kind);
            *entry = (*entry).max(kind);
        };
        for (file, shape) in shapes {
            for GatedMod { name, location, kind } in &shape.gated_mods {
                match target(file, name, location) {
                    Some(Target::Prefix(path)) => add(&mut mods.prefixes, path, *kind),
                    Some(Target::Exact(path)) => add(&mut mods.exact, path, *kind),
                    None => {
                        mods.names.insert(name.clone());
                    }
                }
            }
            for (name, location) in &shape.plain_mods {
                match target(file, name, location) {
                    Some(Target::Prefix(path) | Target::Exact(path)) => {
                        mods.plain.insert(path);
                    }
                    None => {
                        mods.plain_names.insert(name.clone());
                    }
                }
            }
        }
        mods
    }

    /// Loại vùng của cả file (bảo thủ nhất khi nhiều mẫu khớp); `None`: file thường. Không bao giờ "vắng" khi một
    /// `mod x;` bản binary có cũng có thể trỏ tới nó.
    fn kind_of(&self, file: &str) -> Option<Kind> {
        let stem = file.strip_suffix(".rs").unwrap_or(file);
        let under =
            |prefix: &String| stem == prefix.as_str() || file.starts_with(&format!("{prefix}/"));
        let by_prefix =
            self.prefixes.iter().filter(|(prefix, _)| under(prefix)).map(|(_, kind)| *kind);
        let by_path = self.exact.get(file).copied();
        let by_name =
            stem.split('/').any(|part| self.names.contains(part)).then_some(Kind::Differs);
        let kind = by_prefix.chain(by_path).chain(by_name).max();
        let reachable = self.plain.iter().any(|path| under(path) || file == path)
            || stem.split('/').any(|part| self.plain_names.contains(part));
        if kind == Some(Kind::Absent) && reachable { None } else { kind }
    }
}

enum Target {
    /// File `<p>.rs` và mọi file dưới `<p>/`.
    Prefix(String),
    /// Đúng file này (`#[path]`).
    Exact(String),
}

/// File của `mod name;` khai ở `file`: `mod x;` ở `a/lib.rs`, `a/main.rs`, `a/mod.rs` là `a/x`; ở `a/b.rs` là `a/b/x`;
/// `#[path = "p"]` ở `a/b.rs` là `a/p`. `None`: không biết chỗ.
fn target(file: &str, name: &str, location: &Location) -> Option<Target> {
    match location {
        Location::Conventional(inline) => {
            let base = match file.rsplit_once('/') {
                Some((dir, "lib.rs" | "main.rs" | "mod.rs")) => dir.to_owned(),
                _ => file.strip_suffix(".rs").unwrap_or(file).to_owned(),
            };
            let mut path = vec![base];
            path.extend(inline.iter().cloned());
            path.push(name.to_owned());
            Some(Target::Prefix(path.join("/")))
        }
        Location::Path(path) => {
            let dir = file.rsplit_once('/').map_or("", |(dir, _)| dir);
            Some(Target::Exact(normalize(&format!("{dir}/{path}"))))
        }
        Location::Unknown => None,
    }
}

/// Bỏ `.` và `a/..` trong đường dẫn.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "." | "" if !parts.is_empty() => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests;
