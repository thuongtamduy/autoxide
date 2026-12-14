//! Thứ phải tránh khi so một file đổi: item mà mã ở vùng hai lần dựng thấy khác nhau khai (crate khác gọi được), cách
//! chúng có thể được gọi tới, và "vỏ" (khối `impl` / lời gọi macro chạm chúng). Lý lẽ ở đầu `release_clippy.rs`.

use std::collections::{BTreeMap, BTreeSet};

use super::decide::{Crate, Scan, Sources, Texts};
use super::gated::{self, Shape};
use super::items::{self, ImplItem};
use super::lines;
use super::tree::Tree;
use crate::rust_tokens::{Token, spanned};

/// Chỗ một tên phải đứng thì mới chạm được item mang tên đó từ crate khác.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pos {
    /// Mọi chỗ (macro dạng thuộc tính / derive).
    Any,
    /// Trong đường dẫn: sau `::`, trong câu `use`, khi file tự khai / import tên đó, hay mọi chỗ khi file có
    /// `use …::*`.
    Path,
    /// Macro `macro_rules!`: trước `!`, hay như `Path`.
    Bang,
    /// Trường: sau `.`, hay trong `S { tên: … }` / `S { tên, … }` (sau `{` / `,`, trước `:` / `,` / `}` / `..`).
    Field,
}

struct Rule {
    pos: Pos,
    place: String,
}

/// Một item của `impl` riêng của kiểu: gọi bằng `.tên` (khi là phương thức) hay `Kiểu::tên` / `Self::tên`.
struct Call {
    /// Tên kiểu `Self` cùng bí danh của chúng; rỗng: mọi `X::tên` (phương thức của trait).
    types: BTreeSet<String>,
    has_self: bool,
    place: String,
}

pub struct Model {
    names: BTreeMap<String, Vec<Rule>>,
    calls: BTreeMap<String, Vec<Call>>,
    /// Kiểu có khối `impl` riêng sau feature (crate trong workspace): mọi khối `impl` của chúng là "vỏ".
    gated_types: BTreeSet<String>,
    /// Macro chạm tên cần tránh: lời gọi của chúng là "vỏ".
    macros: BTreeSet<String>,
    /// Có `pub use` sau feature có thể là trait: file có `use …::*` có thể nhận trait đó chỉ ở một lần dựng.
    pub_use: bool,
    /// `crate (feature …)` cho lý do.
    pub features: Vec<String>,
}

fn add(
    rules: &mut BTreeMap<String, Vec<Rule>>,
    name: &str,
    pos: Pos,
    place: impl FnOnce() -> String,
) {
    let entry = rules.entry(name.to_owned()).or_default();
    if !entry.iter().any(|rule| rule.pos == pos) {
        entry.push(Rule { pos, place: place() });
    }
}

fn call(item: &ImplItem, place: String) -> Call {
    Call { types: item.types.clone(), has_self: item.has_self, place }
}

impl Model {
    pub fn build(
        crates: &[Crate],
        scans: &BTreeMap<&str, Scan>,
        texts: &Texts,
        reached: &dyn Fn(&Crate) -> bool,
    ) -> Result<Model, String> {
        let mut model = Model {
            names: BTreeMap::new(),
            calls: BTreeMap::new(),
            gated_types: BTreeSet::new(),
            macros: BTreeSet::new(),
            pub_use: false,
            features: Vec::new(),
        };
        for krate in crates.iter().filter(|k| reached(k)) {
            let label = format!("{} (feature {})", krate.name, join(&krate.differing));
            model.features.push(label.clone());
            let shapes = &scans[krate.name.as_str()].shapes;
            let gated: BTreeSet<&String> =
                shapes.iter().flat_map(|(_, s)| &s.gated_declared).collect();
            for (file, shape) in shapes {
                let place = || format!("{file}, {label}");
                for block in shape
                    .gated_impls
                    .iter()
                    .filter(|b| b.self_names.iter().all(|n| !gated.contains(n)))
                {
                    if block.of_trait {
                        return Err(format!(
                            "{file}: an `impl` of a trait for a type that exists in both builds is behind \
                             {label}; its implicit uses (`?`, operators, trait bounds) cannot be traced by name"
                        ));
                    }
                    if krate.member {
                        model.gated_types.extend(block.self_names.iter().cloned());
                    }
                }
                if shape.gated_glob {
                    return Err(format!(
                        "{file}: a `pub use …::*` is behind {label}; the names it exports are unknown"
                    ));
                }
                if let Some(why) = shape.hazards.first() {
                    return Err(format!(
                        "{file}: {why} behind {label}; what it generates cannot be traced by name"
                    ));
                }
                // Tên `pub use` sau feature có thể là trait: crate khai nó là trait, hay không tự khai nó.
                let trait_like = |name: &String| {
                    shapes.iter().any(|(_, s)| s.declared.traits.contains(name))
                        || !shapes.iter().any(|(_, s)| s.declared.items.contains(name))
                };
                model.pub_use |= shape.gated_pub_names.iter().any(trait_like);
                for name in shape.gated_declared.iter().chain(&shape.nested_declared) {
                    add(&mut model.names, name, Pos::Path, place);
                }
                for name in &shape.gated_macros {
                    add(&mut model.names, name, Pos::Bang, place);
                }
                for name in &shape.nested_fields {
                    add(&mut model.names, name, Pos::Field, place);
                }
                for item in &shape.gated_impl_items {
                    model.calls.entry(item.name.clone()).or_default().push(call(item, place()));
                }
                for name in &shape.nested_methods {
                    let any = Call { types: BTreeSet::new(), has_self: true, place: place() };
                    model.calls.entry(name.clone()).or_default().push(any);
                }
            }
        }
        model.add_aliases(crates, texts)?;
        model.add_macros(crates, texts)?;
        Ok(model)
    }

    /// Bí danh của kiểu có item cần tránh (`use a::Kiểu as K;`, `type K = Kiểu<…>;`), ở mọi crate trong workspace:
    /// `K::tên` cũng là gọi item đó.
    fn add_aliases(&mut self, crates: &[Crate], texts: &Texts) -> Result<(), String> {
        let types: BTreeSet<String> =
            self.calls.values().flatten().flat_map(|rule| rule.types.iter().cloned()).collect();
        let mut aliases: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for krate in crates.iter().filter(|k| k.member) {
            for (file, text) in &texts.files[&krate.name] {
                if !types.iter().any(|t| text.contains(t.as_str())) {
                    continue;
                }
                let tokens =
                    spanned(text).ok_or_else(|| format!("{file}: cannot split into tokens"))?;
                for (i, token) in tokens.iter().enumerate() {
                    if token.text == "as"
                        && i > 0
                        && types.contains(&tokens[i - 1].text)
                        && let Some(alias) = tokens.get(i + 1)
                    {
                        let entry = aliases.entry(tokens[i - 1].text.clone()).or_default();
                        entry.insert(alias.text.clone());
                    }
                    if token.text == "type" {
                        let Some(alias) = tokens.get(i + 1) else { continue };
                        let end = tokens[i..]
                            .iter()
                            .position(|t| t.text == ";")
                            .map_or(tokens.len(), |p| i + p);
                        for target in tokens[i + 2..end].iter().filter(|t| types.contains(&t.text))
                        {
                            let entry = aliases.entry(target.text.clone()).or_default();
                            entry.insert(alias.text.clone());
                        }
                    }
                }
            }
        }
        for rule in self.calls.values_mut().flatten() {
            let extra: Vec<String> = rule
                .types
                .iter()
                .flat_map(|t| aliases.get(t).into_iter().flatten().cloned())
                .collect();
            rule.types.extend(extra);
        }
        Ok(())
    }

    /// Macro mà thân chạm tên cần tránh: `macro_rules!` của crate trong workspace (nở ra ở chỗ gọi) và macro của crate
    /// proc-macro trong workspace (sinh mã ở chỗ dùng). Tên macro thành tên cần tránh, lời gọi thành "vỏ"; lặp tới khi
    /// không thêm được.
    fn add_macros(&mut self, crates: &[Crate], texts: &Texts) -> Result<(), String> {
        // (tên, có phải `macro_rules!`, token thân, nơi).
        let mut bodies: Vec<(String, bool, Vec<Token>, String)> = Vec::new();
        for krate in crates.iter().filter(|k| k.member) {
            let mut proc_tokens = Vec::new();
            let mut exported = BTreeSet::new();
            for (file, text) in &texts.files[&krate.name] {
                if !krate.proc_macro && !text.contains("macro_rules") {
                    continue;
                }
                let tokens =
                    spanned(text).ok_or_else(|| format!("{file}: cannot split into tokens"))?;
                if krate.proc_macro {
                    // Mã sinh ra nằm rải trong mọi file của crate: gộp cả crate.
                    exported.extend(items::exported_proc_macros(&tokens));
                    proc_tokens.extend(tokens);
                    continue;
                }
                let tree =
                    Tree::new(&tokens).ok_or_else(|| format!("{file}: unbalanced brackets"))?;
                for (name, body) in items::macro_bodies(&tree) {
                    bodies.push((name, true, body, format!("macro in {file}")));
                }
            }
            for name in exported {
                let place = format!("proc macro of {}", krate.name);
                bodies.push((name, false, proc_tokens.clone(), place));
            }
        }
        loop {
            let mut grew = false;
            for (name, rules_macro, body, place) in &bodies {
                if self.macros.contains(name) || self.body_hits(body).is_none() {
                    continue;
                }
                self.macros.insert(name.clone());
                let pos = if *rules_macro { Pos::Bang } else { Pos::Any };
                add(&mut self.names, name, pos, || place.clone());
                grew = true;
            }
            if !grew {
                return Ok(());
            }
        }
    }

    /// Thân macro `body` chạm tên cần tránh: định danh trần trong thân nở ra ở chỗ gọi nên coi như đường dẫn.
    fn body_hits(&self, body: &[Token]) -> Option<String> {
        let context = Context { glob: true, in_use: &BTreeSet::new(), known: &|_| true };
        (0..body.len()).find_map(|i| self.hit_at(body, i, &context))
    }

    /// `Ok` khi thay đổi của `file` không thể làm hai lần dựng khác kết quả; `Err(lý do)`. `comments_only`: file thuộc
    /// crate có feature khác nhau giữa hai lần dựng (hay crate mà crate đó dùng) — mọi đổi mã bản dựng binary thấy đều
    /// chạy, vì lint theo chỗ dùng ngay trong crate đó (`dead_code`, import trait, `match` đủ nhánh…) không lần được
    /// theo tên.
    pub fn check(
        &self,
        file: &str,
        owner: &Crate,
        comments_only: bool,
        scan: &Scan,
        sources: &dyn Sources,
    ) -> Result<(), String> {
        let old = sources.base(file).unwrap_or_default();
        let new = sources.read(file).unwrap_or_default();
        let whole = scan.mods.kind_of(file);
        let builds = owner.builds();
        let side = |text: &str| -> Result<(Vec<Token>, Shape), String> {
            let tokens = spanned(text).ok_or("cannot split into tokens")?;
            let shape = gated::analyze(&tokens, &builds, whole).ok_or("unbalanced brackets")?;
            Ok((tokens, shape))
        };
        let (old_tokens, old_shape) = side(&old)?;
        let (new_tokens, new_shape) = side(&new)?;
        // Khoá của dòng: chữ cùng trạng thái (trong vùng "vắng" / "khác" hay không). Dòng giữ nguyên chữ mà vào / ra
        // vùng (thêm / bỏ `#[cfg]`, dời ngoặc) thành dòng đổi ở cả hai bản, được xét như mọi dòng đổi.
        let keyed = |text: &str, shape: &Shape| -> Vec<(bool, bool, String)> {
            text.lines()
                .enumerate()
                .map(|(i, line)| {
                    let number = i + 1;
                    let absent = inside(&shape.absent_lines, number);
                    (absent, inside(&shape.differs_lines, number), line.to_owned())
                })
                .collect()
        };
        let diff = lines::diff(&keyed(&old, &old_shape), &keyed(&new, &new_shape));
        let known = |name: &str| {
            [&old_shape, &new_shape].iter().any(|s| {
                s.declared.items.contains(name)
                    || s.imports.contains(name)
                    || s.shared_imports.contains(name)
            })
        };
        for (tokens, shape, changed) in [
            (&old_tokens, &old_shape, &diff.old_changed),
            (&new_tokens, &new_shape, &diff.new_changed),
        ] {
            // Dòng trong vùng "vắng": bản dựng binary không thấy.
            let seen: BTreeSet<usize> = changed
                .iter()
                .copied()
                .filter(|&line| !inside(&shape.absent_lines, line))
                .collect();
            // Dòng đổi (kể cả comment, tài liệu) trong vùng "khác".
            if let Some(line) = seen.iter().find(|&&line| inside(&shape.differs_lines, line)) {
                return Err(format!(
                    "line {line} changes code or docs the two builds see differently ({})",
                    self.features.join(", ")
                ));
            }
            let code: BTreeSet<usize> = tokens
                .iter()
                .flat_map(|token| token.first_line..=token.last_line)
                .filter(|line| seen.contains(line))
                .collect();
            if let (true, Some(line)) = (comments_only, code.iter().next()) {
                return Err(format!(
                    "line {line} changes code of {}, a crate built with different features in the two builds \
                     (or used by one): lints that depend on every use cannot be traced by name",
                    owner.name
                ));
            }
            self.check_side(tokens, shape, &code, &known).map_err(|why| format!("line {why}"))?;
        }
        Ok(())
    }

    /// Kiểm các dòng mã đổi `code` của một bản (ở mốc hay hiện tại); `Err("<dòng>: lý do")`.
    fn check_side(
        &self,
        tokens: &[Token],
        shape: &Shape,
        code: &BTreeSet<usize>,
        known: &dyn Fn(&str) -> bool,
    ) -> Result<(), String> {
        let Some(&first) = code.iter().next() else { return Ok(()) };
        let tree = Tree::new(tokens).ok_or("0: unbalanced brackets")?;
        let features = self.features.join(", ");
        // "Vỏ": khối `impl` của kiểu có `impl` sau feature, lời gọi macro chạm mã sau feature.
        let mut shells: Vec<(usize, usize)> = shape
            .impl_blocks
            .iter()
            .filter(|b| !b.self_names.is_disjoint(&self.gated_types))
            .map(|b| b.lines)
            .collect();
        shells.extend(items::invocations(&tree, &self.macros));
        if let Some(line) = code.iter().find(|&&line| inside(&shells, line)) {
            return Err(format!(
                "{line}: inside an `impl` or macro call that also reaches code behind a feature ({features})"
            ));
        }
        // `use …::*` ngoài vùng "vắng": tên item của crate khác đứng trần được.
        let glob = tokens.windows(2).any(|w| {
            w[0].text == "::" && w[1].text == "*" && !inside(&shape.absent_lines, w[1].first_line)
        });
        if glob && self.pub_use {
            return Err(format!(
                "{first}: the file has a `use …::*`, and a `pub use` is behind a feature ({features}): a trait it \
                 brings in is used without its name"
            ));
        }
        let in_use = use_statements(&tree);
        let context = Context { glob, in_use: &in_use, known };
        for (i, token) in tokens.iter().enumerate() {
            if !(token.first_line..=token.last_line).any(|l| code.contains(&l)) {
                continue;
            }
            if let Some(why) = self.hit_at(tokens, i, &context) {
                return Err(format!("{}: {why}", token.first_line));
            }
        }
        Ok(())
    }

    /// Token `i` chạm item cần tránh ở đúng vị trí; trả lý do.
    fn hit_at(&self, tokens: &[Token], i: usize, context: &Context) -> Option<String> {
        let text = |j: usize| tokens.get(j).map_or("", |t| t.text.as_str());
        let before = |back: usize| i.checked_sub(back).map_or("", text);
        let (token, after) = (text(i), text(i + 1));
        let is_string = items::string_value(token).is_some();
        let mut names = BTreeSet::new();
        items::add_names(token, &mut names);
        if before(1) == "." && token.chars().all(|c| c.is_ascii_digit()) {
            names.insert(format!(".{token}"));
        }
        for name in names {
            let path = context.glob
                || before(1) == "::"
                || context.in_use.contains(&i)
                || (context.known)(&name);
            let field = before(1) == "."
                || (matches!(before(1), "{" | ",") && matches!(after, ":" | "," | "}" | ".."));
            let matches = |rule: &&Rule| match rule.pos {
                Pos::Any => true,
                _ if is_string => false,
                Pos::Path => path,
                Pos::Bang => path || after == "!",
                Pos::Field => field,
            };
            if let Some(rule) = self.names.get(&name).into_iter().flatten().find(matches) {
                return Some(format!(
                    "`{name}` is also named by code the two builds see differently ({})",
                    rule.place
                ));
            }
        }
        // Lời gọi item của `impl` mà mã sau feature khai: `.tên`, `Kiểu::tên`, `Self::tên`, `<…>::tên`.
        let hit = |rule: &&Call| match before(1) {
            "." => rule.has_self,
            "::" => {
                let prefix = before(2);
                rule.types.is_empty()
                    || matches!(prefix, "Self" | ">")
                    || rule.types.contains(prefix)
            }
            _ => false,
        };
        self.calls.get(token).into_iter().flatten().find(hit).map(|rule| {
            format!(
                "`{token}` is an `impl` item that code the two builds see differently declares ({})",
                rule.place
            )
        })
    }
}

/// Ngữ cảnh của một file khi xét vị trí "đường dẫn" của tên.
struct Context<'a> {
    /// File có `use …::*`: tên item đứng trần được.
    glob: bool,
    /// Vị trí token nằm trong câu `use`.
    in_use: &'a BTreeSet<usize>,
    /// Tên file tự khai hay import: đứng trần cũng là chính nó.
    known: &'a dyn Fn(&str) -> bool,
}

/// Vị trí token nằm trong câu `use … ;`.
fn use_statements(tree: &Tree) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    for i in (0..tree.tokens.len()).filter(|&i| tree.text(i) == "use") {
        found.extend(i..tree.item_end(i + 1));
    }
    found
}

fn inside(ranges: &[(usize, usize)], line: usize) -> bool {
    ranges.iter().any(|&(a, b)| a <= line && line <= b)
}

fn join(set: &BTreeSet<String>) -> String {
    set.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
}
