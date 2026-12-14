//! Quyết định của `release-clippy --needed-since`: thay đổi có thể làm `cargo clippy -p autoxide` đỏ trong khi
//! clippy cả workspace xanh không. Lý lẽ ở đầu `release_clippy.rs`; ở đây là cách làm.

use std::collections::{BTreeMap, BTreeSet};

use super::gated::{self, Builds, GatedMod, Kind, Location, Shape};
use super::items;
use super::model::Model;
use super::tree::Tree;
use crate::affected::{Affected, touched};
use crate::rust_tokens::{Token, spanned};
use crate::workspace::Workspace;

/// Một crate của bản dựng binary mà quyết định cần biết.
#[derive(Debug, Clone, Default)]
pub struct Crate {
    pub name: String,
    /// Thư mục: tương đối so với gốc repo (crate trong workspace) hay tuyệt đối (crate ngoài).
    pub dir: String,
    pub member: bool,
    pub proc_macro: bool,
    /// Bộ feature của từng bản dựng phía đích của crate, ở bản dựng binary và ở lần workspace.
    pub release: Vec<BTreeSet<String>>,
    pub workspace: Vec<BTreeSet<String>>,
    /// Feature không bật ở mọi bản dựng (hai lần dựng); rỗng: như nhau.
    pub differing: BTreeSet<String>,
    /// Crate trong workspace mà mã gọi tới được crate này (dependency thường, không qua proc-macro), kể cả chính nó.
    pub users: BTreeSet<String>,
}

impl Crate {
    pub(super) fn builds(&self) -> Builds<'_> {
        Builds { release: &self.release, workspace: &self.workspace, differing: &self.differing }
    }
}

/// Đọc mã nguồn (tách riêng để test không cần repo thật).
pub trait Sources {
    /// File `.rs` của crate (trừ `tests/`, `benches/`, `examples/` ở gốc crate), dạng đường dẫn [`Sources::read`] đọc.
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
    if matches!(touched(workspace, changed, false), Affected::All) {
        return Err("shared build files changed (Cargo.toml, Cargo.lock, toolchain, clippy.toml…)"
            .to_owned());
    }
    let members: BTreeMap<&str, &Crate> =
        crates.iter().filter(|c| c.member).map(|c| (c.name.as_str(), c)).collect();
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
    // Crate có file đổi, và crate có feature khác mà chúng gọi tới được: phân tích cả crate.
    let owners: BTreeSet<&str> = candidates.iter().map(|(_, owner)| owner.name.as_str()).collect();
    let reached = |krate: &Crate| {
        !krate.differing.is_empty() && owners.iter().any(|o| krate.users.contains(*o))
    };
    let mut scans: BTreeMap<&str, Scan> = BTreeMap::new();
    for krate in crates.iter().filter(|k| owners.contains(k.name.as_str()) || reached(k)) {
        scans.insert(&krate.name, Scan::new(krate, &texts, changed, sources)?);
    }
    let analyzed: Vec<(&str, &Crate)> = candidates
        .into_iter()
        .filter(|(file, owner)| {
            !matches!(scans[owner.name.as_str()].mods.kind_of(file), Some(Kind::Absent { .. }))
        })
        .collect();
    if analyzed.is_empty() {
        return Ok(
            "no Rust file of the binary build changed (only tests, test-only modules, benches, examples, embedded \
             data, or crates the binary does not use)"
                .to_owned(),
        );
    }
    // `build.rs` của crate ngoài đổi được feature thành `cfg` khác (`cfg_aliases`…), không thấy ở mã nguồn.
    let built = crates.iter().find(|k| {
        !k.member && reached(k) && sources.read(&format!("{}/build.rs", k.dir)).is_some()
    });
    if let Some(krate) = built {
        return Err(format!(
            "{} has a build script and its features differ between the two builds",
            krate.name
        ));
    }
    let model = Model::build(crates, &scans, &texts, &reached)?;
    for (file, owner) in &analyzed {
        // Crate có feature khác (hay crate mà một crate như thế dùng): chỉ bỏ khi không đổi mã bản dựng binary thấy.
        let comments_only = owner.users.iter().any(|user| {
            crates.iter().any(|k| k.member && &k.name == user && !k.differing.is_empty())
        });
        model
            .check(file, owner, comments_only, &scans[owner.name.as_str()], sources)
            .map_err(|why| format!("{file}: {why}"))?;
    }
    let files: Vec<&str> =
        analyzed.iter().map(|(file, _)| *file).collect::<BTreeSet<_>>().into_iter().collect();
    Ok(format!(
        "{} change no code the two builds see differently, and no name such code uses ({}); CI still runs this step",
        files.join(", "),
        if model.features.is_empty() {
            "no feature differs".to_owned()
        } else {
            model.features.join(", ")
        }
    ))
}

/// `Ok(true)`: file Rust của bản dựng binary, cần so chi tiết; `Ok(false)`: không vào bản dựng đó, hay chỉ là dữ liệu.
fn classify(file: &str, owner: &Crate, texts: &Texts) -> Result<bool, String> {
    let rust = file.ends_with(".rs");
    let Some(inner) = file.strip_prefix(&format!("{}/", owner.dir)) else {
        // File ngoài thư mục crate được nhúng bằng `include_str!` / `include_bytes!`.
        return if rust {
            Err(format!("{file}: Rust file embedded by {}", owner.name))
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
    // Dữ liệu (`include_str!`: bản dịch, JSON…) là hằng chuỗi, như nhau ở hai lần dựng — trừ khi có `include!` (nhúng
    // MÃ Rust từ file).
    if texts.code_include {
        return Err(format!(
            "{file}: non-Rust file, and the binary build uses `include!` (code from a file)"
        ));
    }
    Ok(false)
}

/// Mã hiện tại của mọi file `.rs` của crate trong workspace và crate có feature khác.
pub(super) struct Texts {
    pub(super) files: BTreeMap<String, Vec<(String, String)>>,
    code_include: bool,
    /// Có `#[path = "../…"]`: mô-đun lấy file ngoài `src/`.
    path_up: bool,
}

impl Texts {
    fn read(crates: &[Crate], sources: &dyn Sources) -> Result<Texts, String> {
        let mut files = BTreeMap::new();
        for krate in crates.iter().filter(|k| k.member || !k.differing.is_empty()) {
            let mut texts = Vec::new();
            for file in sources.files(krate) {
                let text = sources.read(&file).ok_or_else(|| format!("cannot read {file}"))?;
                texts.push((file, text));
            }
            files.insert(krate.name.clone(), texts);
        }
        let code_include = crates.iter().filter(|k| k.member).any(|k| {
            files[&k.name]
                .iter()
                .any(|(_, text)| text.contains("include!(") || text.contains("include! ("))
        });
        let path_up = files
            .values()
            .flatten()
            .any(|(_, text)| text.contains("path = \"..") || text.contains("path=\".."));
        Ok(Texts { files, code_include, path_up })
    }
}

/// Phân tích mọi file của một crate (bản hiện tại, cộng bản ở mốc của file đã đổi: tên bị xoá vẫn tính).
pub(super) struct Scan {
    pub(super) shapes: Vec<(String, Shape)>,
    pub(super) mods: Mods,
}

impl Scan {
    fn new(
        krate: &Crate,
        texts: &Texts,
        changed: &[String],
        sources: &dyn Sources,
    ) -> Result<Scan, String> {
        let mut all: Vec<(String, Vec<Token>)> = Vec::new();
        let current = texts.files.get(&krate.name).map(Vec::as_slice).unwrap_or_default();
        let old = changed
            .iter()
            .filter(|file| {
                krate.member
                    && file.starts_with(&format!("{}/", krate.dir))
                    && file.ends_with(".rs")
            })
            .filter_map(|file| Some((file.clone(), sources.base(file)?)));
        for (file, text) in current.iter().cloned().chain(old) {
            let tokens =
                spanned(&text).ok_or_else(|| format!("{file}: cannot split into tokens"))?;
            // `macro_rules!` đặt `#[cfg(feature = …)]` lên mã nó nhận (`cfg_rt!`): mã ở chỗ gọi vắng ở một bản mà
            // không có `cfg` nào để thấy.
            if krate.member && !krate.differing.is_empty() {
                let tree =
                    Tree::new(&tokens).ok_or_else(|| format!("{file}: unbalanced brackets"))?;
                for (name, body) in items::macro_bodies(&tree) {
                    let feature = body.windows(3).find(|w| {
                        w[0].text == "feature"
                            && w[1].text == "="
                            && items::string_value(&w[2].text)
                                .is_some_and(|f| krate.differing.contains(f))
                    });
                    if let Some(w) = feature {
                        return Err(format!(
                            "{file}: macro `{name}` puts a feature condition ({}) on the code it is given",
                            w[2].text
                        ));
                    }
                }
            }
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
                return Ok(Scan { shapes, mods });
            }
            mods = found;
        }
    }
}

/// File của các mô-đun khai trong một vùng, với loại vùng.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Mods {
    /// Đường dẫn bỏ `.rs`: file `<p>.rs` và mọi file dưới `<p>/`.
    prefixes: BTreeMap<String, Kind>,
    /// File đúng đường dẫn (`#[path]`).
    exact: BTreeMap<String, Kind>,
    /// Tên: mọi file tên `<tên>.rs` hay dưới thư mục `<tên>`, khi không biết chỗ. Luôn coi là vùng "khác" (không bao
    /// giờ bỏ qua file nhờ nó: có thể trùng tên file thường).
    names: BTreeSet<String>,
}

impl Mods {
    /// `mod x;` ở `a/lib.rs`, `a/main.rs`, `a/mod.rs` là `a/x`; ở `a/b.rs` là `a/b/x`; `#[path = "p"]` ở `a/b.rs` là
    /// `a/p`.
    fn of(shapes: &[(String, Shape)]) -> Mods {
        let mut mods = Mods::default();
        let add = |map: &mut BTreeMap<String, Kind>, key: String, kind: Kind| {
            let entry = map.entry(key).or_insert(kind);
            *entry = (*entry).max(kind);
        };
        for (file, shape) in shapes {
            let dir = file.rsplit_once('/').map_or("", |(dir, _)| dir);
            for GatedMod { name, location, kind } in &shape.gated_mods {
                match location {
                    Location::Conventional(inline) => {
                        let base = match file.rsplit_once('/') {
                            Some((dir, "lib.rs" | "main.rs" | "mod.rs")) => dir.to_owned(),
                            _ => file.strip_suffix(".rs").unwrap_or(file).to_owned(),
                        };
                        let mut path = vec![base];
                        path.extend(inline.iter().cloned());
                        path.push(name.clone());
                        add(&mut mods.prefixes, path.join("/"), *kind);
                    }
                    Location::Path(path) => {
                        add(&mut mods.exact, normalize(&format!("{dir}/{path}")), *kind)
                    }
                    Location::Unknown => {
                        mods.names.insert(name.clone());
                    }
                }
            }
        }
        mods
    }

    /// Loại vùng của cả file (bảo thủ nhất khi nhiều mẫu khớp); `None`: file thường.
    pub(super) fn kind_of(&self, file: &str) -> Option<Kind> {
        let stem = file.strip_suffix(".rs").unwrap_or(file);
        let by_prefix = self
            .prefixes
            .iter()
            .filter(|(prefix, _)| {
                stem == prefix.as_str() || file.starts_with(&format!("{prefix}/"))
            })
            .map(|(_, kind)| *kind);
        let by_path = self.exact.get(file).copied();
        let by_name =
            stem.split('/').any(|part| self.names.contains(part)).then_some(Kind::Differs);
        by_prefix.chain(by_path).chain(by_name).max()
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
