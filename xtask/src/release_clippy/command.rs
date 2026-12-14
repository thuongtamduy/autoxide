//! `cargo xtask release-clippy --needed-since <mốc>`: in `true` / `false` — gate nhanh có cần chạy
//! `cargo clippy -p autoxide` không; lý do ra stderr.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use super::decide::{self, Crate, Sources};
use super::features;
use crate::api_diff::git;
use crate::{affected, workspace};

pub fn needed_since(base: &str) -> ExitCode {
    match decide_since(base) {
        Ok((needed, reason)) => {
            eprintln!("release-clippy: {reason}");
            println!("{needed}");
        }
        Err(error) => {
            // Không biết chắc thì chạy.
            eprintln!("release-clippy: {error}; running it");
            println!("true");
        }
    }
    ExitCode::SUCCESS
}

fn decide_since(base: &str) -> Result<(bool, String), String> {
    let workspace = workspace::load()?;
    let changed = affected::changed_files(&workspace.root, base)?;
    let merge_base = git(&workspace.root, &["merge-base", "HEAD", base])?.trim().to_owned();
    let features::Loaded {
        release,
        release_target,
        workspace_target,
        differing,
        proc_macros,
        deps,
    } = features::load()?;
    if let Some((key, diff)) = proc_macros.iter().next() {
        return Ok((
            true,
            format!("proc macro {key} is built with different features ({})", join(diff)),
        ));
    }
    let root = workspace.root.display().to_string();
    // Crate trong workspace (khoá `tên bản`) → những gì mã của nó gọi tới được.
    let reach: Vec<(String, BTreeSet<String>)> = release
        .iter()
        .filter(|(_, node)| node.path.is_some())
        .map(|(key, node)| (node.name.clone(), deps.reach(key)))
        .collect();
    let mut crates = Vec::new();
    for (key, node) in &release {
        let member = node.path.as_deref().and_then(|path| path.strip_prefix(&format!("{root}/")));
        let differing = differing.get(key).cloned().unwrap_or_default();
        // Crate ngoài chỉ cần khi feature của nó khác nhau giữa các bản dựng.
        let dir = match member {
            Some(dir) => dir.to_owned(),
            None if differing.is_empty() => continue,
            None => deps
                .dirs
                .get(key)
                .cloned()
                .ok_or_else(|| format!("cannot find the sources of {key}"))?,
        };
        let users = reach
            .iter()
            .filter(|(_, set)| set.contains(key))
            .map(|(name, _)| name.clone())
            .collect();
        let sets = |graph: &features::Graph| {
            graph.get(key).map(|n| n.instances.clone()).unwrap_or_default()
        };
        crates.push(Crate {
            name: node.name.clone(),
            dir,
            member: member.is_some(),
            proc_macro: node.proc_macro,
            release: sets(&release_target),
            workspace: sets(&workspace_target),
            differing,
            users,
        });
    }
    let sources = Disk { root: workspace.root.clone(), merge_base };
    Ok(decide::needed(&workspace, &changed, &crates, &sources))
}

fn join(set: &BTreeSet<String>) -> String {
    set.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
}

struct Disk {
    root: PathBuf,
    merge_base: String,
}

impl Disk {
    fn path(&self, file: &str) -> PathBuf {
        if Path::new(file).is_absolute() { PathBuf::from(file) } else { self.root.join(file) }
    }
}

impl Sources for Disk {
    fn files(&self, krate: &Crate) -> Vec<String> {
        let dir = self.path(&krate.dir);
        let mut found = Vec::new();
        walk(&dir, &dir, &mut found);
        found
            .into_iter()
            .map(|inner| {
                if krate.member {
                    format!("{}/{inner}", krate.dir)
                } else {
                    format!("{}/{inner}", dir.display())
                }
            })
            .collect()
    }

    fn read(&self, file: &str) -> Option<String> {
        std::fs::read_to_string(self.path(file)).ok()
    }

    fn base(&self, file: &str) -> Option<String> {
        git(&self.root, &["show", &format!("{}:{file}", self.merge_base)]).ok()
    }
}

/// File `.rs` dưới `dir` (đường dẫn tương đối so với `top`), trừ `tests/`, `benches/`, `examples/` ở gốc crate và
/// `target/`.
fn walk(top: &Path, dir: &Path, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(inner) = path.strip_prefix(top) else { continue };
        let inner = inner.to_string_lossy().replace('\\', "/");
        if path.is_dir() {
            if !["tests", "benches", "examples", "target"].contains(&inner.as_str()) {
                walk(top, &path, found);
            }
        } else if inner.ends_with(".rs") {
            found.push(inner);
        }
    }
}
