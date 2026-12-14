//! Thứ phải tránh khi so một file đổi: tên mà mã ở vùng hai lần dựng thấy khác nhau khai hay dùng, cách chúng có thể
//! được gọi tới, và "vỏ" (item / lời gọi macro chứa vùng đó). Lý lẽ ở đầu `release_clippy.rs`.

use std::collections::{BTreeMap, BTreeSet};

use super::decide::{Crate, Scan, Sources, Texts};
use super::gated::{self, Shape};
use super::items::{self, ImplItem};
use super::lines;
use super::tree::Tree;
use crate::rust_tokens::{Token, spanned};

/// Chỗ một tên phải đứng thì mới chạm được item mang tên đó.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pos {
    /// Mọi chỗ (tên trong crate của chính item, trường, biến thể, macro dạng thuộc tính / derive).
    Any,
    /// Trong đường dẫn: sau `::`, trong câu `use`, hay mọi chỗ khi file có `use …::*`. Item của crate khác chỉ gọi
    /// được như vậy.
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

type Rules = BTreeMap<String, Vec<Rule>>;
type Calls = BTreeMap<String, Vec<Call>>;

pub struct Model {
    /// Áp cho mọi file: item khai sau feature (crate khác gọi được), macro chạm chúng.
    exported: Rules,
    calls: Calls,
    /// Crate có feature khác → chỉ áp cho file của crate đó: tên mà mã sau feature dùng và crate khai (lint theo chỗ
    /// dùng: `dead_code`, import thừa…), macro chạm chúng.
    internal: BTreeMap<String, Rules>,
    internal_calls: BTreeMap<String, Calls>,
    /// Kiểu có khối `impl` riêng sau feature (crate trong workspace): mọi khối `impl` của chúng là "vỏ".
    gated_types: BTreeSet<String>,
    /// Macro chạm tên cần tránh: lời gọi của chúng là "vỏ" (mọi file / file của một crate).
    macros: BTreeSet<String>,
    internal_macros: BTreeMap<String, BTreeSet<String>>,
    /// Có `pub use` sau feature: file có `use …::*` có thể nhận một trait chỉ ở một lần dựng.
    pub_use: bool,
    /// `crate (feature …)` cho lý do.
    pub features: Vec<String>,
}

fn add(rules: &mut Rules, name: &str, pos: Pos, place: impl FnOnce() -> String) {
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
            exported: Rules::new(),
            calls: Calls::new(),
            internal: BTreeMap::new(),
            internal_calls: BTreeMap::new(),
            gated_types: BTreeSet::new(),
            macros: BTreeSet::new(),
            internal_macros: BTreeMap::new(),
            pub_use: false,
            features: Vec::new(),
        };
        for krate in crates.iter().filter(|k| reached(k)) {
            let label = format!("{} (feature {})", krate.name, join(&krate.differing));
            model.features.push(label.clone());
            let shapes = &scans[krate.name.as_str()].shapes;
            let gated: BTreeSet<&String> =
                shapes.iter().flat_map(|(_, s)| &s.gated_declared).collect();
            let mut declared: BTreeSet<&String> = gated.clone();
            let mut fields: BTreeSet<&String> = BTreeSet::new();
            for (_, shape) in shapes {
                declared.extend(&shape.declared.items);
                declared.extend(&shape.shared_imports);
                fields.extend(&shape.declared.fields);
            }
            let impl_items: Vec<&ImplItem> =
                shapes.iter().flat_map(|(_, s)| &s.impl_items).collect();
            let mut internal = Rules::new();
            let mut internal_calls = Calls::new();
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
                for name in &shape.gated_declared {
                    add(&mut model.exported, name, Pos::Path, place);
                }
                for name in &shape.gated_macros {
                    add(&mut model.exported, name, Pos::Bang, place);
                }
                for name in &shape.nested_declared {
                    add(&mut model.exported, name, Pos::Path, place);
                }
                for name in &shape.nested_fields {
                    add(&mut model.exported, name, Pos::Field, place);
                }
                for item in &shape.gated_impl_items {
                    model.calls.entry(item.name.clone()).or_default().push(call(item, place()));
                }
                for name in &shape.nested_methods {
                    let any = Call { types: BTreeSet::new(), has_self: true, place: place() };
                    model.calls.entry(name.clone()).or_default().push(any);
                }
                if !krate.member {
                    continue;
                }
                for name in &shape.names {
                    if declared.contains(name) {
                        add(&mut internal, name, Pos::Path, place);
                    }
                    if fields.contains(name) {
                        add(&mut internal, name, Pos::Field, place);
                    }
                    if !internal_calls.contains_key(name) {
                        let rules: Vec<Call> = impl_items
                            .iter()
                            .filter(|item| &item.name == name)
                            .map(|item| call(item, place()))
                            .collect();
                        if !rules.is_empty() {
                            internal_calls.insert(name.clone(), rules);
                        }
                    }
                }
            }
            if krate.member {
                model.internal.insert(krate.name.clone(), internal);
                model.internal_calls.insert(krate.name.clone(), internal_calls);
            }
        }
        model.add_aliases(crates, texts)?;
        model.add_macros(crates, texts)?;
        Ok(model)
    }

    /// Bí danh của kiểu có item cần tránh (`use a::Kiểu as K;`, `type K = Kiểu<…>;`), ở mọi crate trong workspace:
    /// `K::tên` cũng là gọi item đó.
    fn add_aliases(&mut self, crates: &[Crate], texts: &Texts) -> Result<(), String> {
        // Hàm thường (không phải closure): closure không trả được tham chiếu `&mut` vào thứ nó mượn.
        fn rules(model: &mut Model) -> impl Iterator<Item = &mut Call> {
            let internal = model.internal_calls.values_mut().flat_map(|calls| calls.values_mut());
            model.calls.values_mut().chain(internal).flatten()
        }
        let types: BTreeSet<String> =
            rules(self).flat_map(|rule| rule.types.iter().cloned()).collect();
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
        for rule in rules(self) {
            let extra: Vec<String> = rule
                .types
                .iter()
                .flat_map(|t| aliases.get(t).into_iter().flatten().cloned())
                .collect();
            rule.types.extend(extra);
        }
        Ok(())
    }

    /// Macro mà thân nhắc tên cần tránh: `macro_rules!` của crate trong workspace (nở ra ở chỗ gọi) và macro của
    /// crate proc-macro trong workspace (sinh mã ở chỗ dùng). Tên macro thành tên cần tránh, lời gọi thành "vỏ"; lặp
    /// tới khi không thêm được. `macro_rules!` không `#[macro_export]` chỉ gọi được trong crate của nó; thân nhắc tên
    /// riêng (`internal`) của crate K chỉ áp cho file của K.
    fn add_macros(&mut self, crates: &[Crate], texts: &Texts) -> Result<(), String> {
        // (tên, `macro_rules!` hay proc-macro, token thân, crate khai, xuất ra ngoài crate, nơi).
        let mut bodies: Vec<(String, bool, Vec<Token>, String, bool, String)> = Vec::new();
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
                let public = text.contains("macro_export");
                for (name, body) in items::macro_bodies(&tree) {
                    let place = format!("macro in {file}");
                    bodies.push((name, true, body, krate.name.clone(), public, place));
                }
            }
            for name in exported {
                let place = format!("proc macro of {}", krate.name);
                bodies.push((name, false, proc_tokens.clone(), krate.name.clone(), true, place));
            }
        }
        loop {
            let mut grew = false;
            for (name, rules_macro, body, krate, public, place) in &bodies {
                let pos = if *rules_macro { Pos::Bang } else { Pos::Any };
                // Proc-macro dùng được ở mọi crate; `macro_rules!` chỉ ở crate của nó, trừ khi xuất.
                let owners: Vec<Option<String>> = if *public {
                    std::iter::once(None).chain(self.internal.keys().cloned().map(Some)).collect()
                } else {
                    vec![Some(krate.clone())]
                };
                for owner in owners {
                    if self.body_hits(body, owner.as_deref()).is_none() {
                        continue;
                    }
                    let (rules, shells) = match &owner {
                        None => (&mut self.exported, &mut self.macros),
                        Some(owner) => (
                            self.internal.entry(owner.clone()).or_default(),
                            self.internal_macros.entry(owner.clone()).or_default(),
                        ),
                    };
                    if shells.insert(name.clone()) {
                        add(rules, name, pos, || place.clone());
                        grew = true;
                    }
                }
            }
            if !grew {
                return Ok(());
            }
        }
    }

    /// Thân macro `body` chạm tên cần tránh (của mọi file, cộng tên riêng của crate `owner`): định danh trần trong thân
    /// nở ra ở chỗ gọi nên coi như đường dẫn. Trả lý do.
    fn body_hits(&self, body: &[Token], owner: Option<&str>) -> Option<String> {
        let context = Context { glob: true, in_use: &BTreeSet::new(), known: &|_| true };
        (0..body.len()).find_map(|i| self.hit_at(body, i, &context, owner))
    }

    /// `Ok` khi thay đổi của `file` không thể làm hai lần dựng khác kết quả; `Err(lý do)`.
    pub fn check(
        &self,
        file: &str,
        owner: &Crate,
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
                    (
                        inside(&shape.absent_lines, i + 1),
                        inside(&shape.differs_lines, i + 1),
                        line.to_owned(),
                    )
                })
                .collect()
        };
        let diff = lines::diff(&keyed(&old, &old_shape), &keyed(&new, &new_shape));
        let same_code = old_tokens.iter().map(|t| &t.text).eq(new_tokens.iter().map(|t| &t.text));
        if !same_code && (old_shape.gated_private_use || new_shape.gated_private_use) {
            return Err("the file has a `use` behind a feature: calls through a trait it imports do not name the \
                        trait"
                .to_owned());
        }
        let known = |name: &str| {
            [&old_shape, &new_shape].iter().any(|s| {
                s.declared.items.contains(name)
                    || s.imports.contains(name)
                    || s.shared_imports.contains(name)
            })
        };
        let local = |name: &str| {
            (old_shape.names.contains(name) || new_shape.names.contains(name))
                && (old_shape.imports.contains(name) || new_shape.imports.contains(name))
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
            // 2. Dòng đổi (kể cả comment, tài liệu) trong vùng "khác".
            if let Some(line) = seen.iter().find(|&&line| inside(&shape.differs_lines, line)) {
                return Err(format!(
                    "line {line} changes code or docs the two builds see differently ({})",
                    self.features.join(", ")
                ));
            }
            if same_code {
                continue;
            }
            let code: BTreeSet<usize> = tokens
                .iter()
                .flat_map(|token| token.first_line..=token.last_line)
                .filter(|line| seen.contains(line))
                .collect();
            self.check_side(owner, tokens, shape, &code, &local, &known)
                .map_err(|why| format!("line {why}"))?;
        }
        Ok(())
    }

    /// Kiểm các dòng mã đổi `code` của một bản (ở mốc hay hiện tại); `Err("<dòng>: lý do")`.
    fn check_side(
        &self,
        owner: &Crate,
        tokens: &[Token],
        shape: &Shape,
        code: &BTreeSet<usize>,
        local: &dyn Fn(&str) -> bool,
        known: &dyn Fn(&str) -> bool,
    ) -> Result<(), String> {
        let tree = Tree::new(tokens).ok_or("0: unbalanced brackets")?;
        let features = self.features.join(", ");
        // 3. "Vỏ": item chứa vùng, khối `impl` của kiểu có `impl` sau feature, lời gọi macro chạm mã sau feature.
        let mut shells = shape.enclosures.clone();
        shells.extend(
            shape
                .impl_blocks
                .iter()
                .filter(|b| !b.self_names.is_disjoint(&self.gated_types))
                .map(|b| b.lines),
        );
        let mut macros = self.macros.clone();
        macros.extend(self.internal_macros.get(&owner.name).into_iter().flatten().cloned());
        shells.extend(items::invocations(&tree, &macros));
        if let Some(line) = code.iter().find(|&&line| inside(&shells, line)) {
            return Err(format!(
                "{line}: inside an item, `impl` or macro call that also holds code behind a feature ({features})"
            ));
        }
        // 4. Tên trên dòng mã đổi, ở chỗ chạm được item cần tránh.
        let in_use = use_statements(&tree);
        // `use …::*` ngoài vùng "vắng": tên item của crate khác đứng trần được.
        let glob = tokens.windows(2).any(|w| {
            w[0].text == "::" && w[1].text == "*" && !inside(&shape.absent_lines, w[1].first_line)
        });
        if glob && self.pub_use && !code.is_empty() {
            let line = code.iter().next().copied().unwrap_or_default();
            return Err(format!(
                "{line}: the file has a `use …::*`, and a `pub use` is behind a feature ({features}): a trait it \
                 brings in is used without its name"
            ));
        }
        let context = Context { glob, in_use: &in_use, known };
        for (i, token) in tokens.iter().enumerate() {
            if !(token.first_line..=token.last_line).any(|l| code.contains(&l)) {
                continue;
            }
            if let Some(why) = self.hit_at(tokens, i, &context, Some(&owner.name)) {
                return Err(format!("{}: {why}", token.first_line));
            }
            for name in Self::names_at(tokens, i) {
                if local(&name) {
                    return Err(format!(
                        "{}: `{name}` is imported here and used by code the two builds see differently",
                        token.first_line
                    ));
                }
            }
        }
        Ok(())
    }

    /// Tên của token `i` (định danh, chữ trong chuỗi, trường đánh số `.N`).
    fn names_at(tokens: &[Token], i: usize) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        items::add_names(&tokens[i].text, &mut names);
        if i > 0 && tokens[i - 1].text == "." && tokens[i].text.chars().all(|c| c.is_ascii_digit())
        {
            names.insert(format!(".{}", tokens[i].text));
        }
        names
    }

    /// Token `i` chạm item cần tránh (của mọi file, cộng của crate `owner`) ở đúng vị trí; trả lý do.
    fn hit_at(
        &self,
        tokens: &[Token],
        i: usize,
        context: &Context,
        owner: Option<&str>,
    ) -> Option<String> {
        let text = |j: usize| tokens.get(j).map_or("", |t| t.text.as_str());
        let before = |back: usize| i.checked_sub(back).map_or("", text);
        let (token, after) = (text(i), text(i + 1));
        let is_string = items::string_value(token).is_some();
        let internal = owner.and_then(|owner| self.internal.get(owner));
        for name in Self::names_at(tokens, i) {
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
            let rules =
                self.exported.get(&name).into_iter().chain(internal.and_then(|r| r.get(&name)));
            if let Some(rule) = rules.flatten().find(matches) {
                return Some(format!(
                    "`{name}` is also named by code the two builds see differently ({})",
                    rule.place
                ));
            }
        }
        // 5. Lời gọi item của `impl` mà mã sau feature khai hay dùng: `.tên`, `Kiểu::tên`, `Self::tên`, `<…>::tên`.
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
        let internal_calls = owner.and_then(|owner| self.internal_calls.get(owner));
        let rules = self
            .calls
            .get(token)
            .into_iter()
            .chain(internal_calls.and_then(|c| c.get(token)))
            .flatten();
        rules.into_iter().find(hit).map(|rule| {
            format!(
                "`{token}` is an `impl` item that code the two builds see differently declares or uses ({})",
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
        let end = tree.item_end(i + 1);
        found.extend(i..end);
    }
    found
}

fn inside(ranges: &[(usize, usize)], line: usize) -> bool {
    ranges.iter().any(|&(a, b)| a <= line && line <= b)
}

fn join(set: &BTreeSet<String>) -> String {
    set.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
}
