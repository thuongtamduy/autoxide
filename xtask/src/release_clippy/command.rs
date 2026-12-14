//! `cargo xtask release-clippy --needed-since <mốc>`: in `true` / `false` — gate nhanh có cần chạy
//! `cargo clippy -p autoxide` không; lý do ra stderr.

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
    let features::Loaded { release, release_target, workspace_target, differing } =
        features::load()?;
    let root = workspace.root.display().to_string();
    let mut crates = Vec::new();
    // Chỉ crate trong workspace: file đổi chỉ nằm ở đó, và cần bộ feature của chúng để biết `cfg` nào sai ở bản binary.
    for (key, node) in &release {
        let Some(dir) =
            node.path.as_deref().and_then(|path| path.strip_prefix(&format!("{root}/")))
        else {
            continue;
        };
        let sets = |graph: &features::Graph| {
            graph.get(key).map(|n| n.instances.clone()).unwrap_or_default()
        };
        crates.push(Crate {
            name: node.name.clone(),
            dir: dir.to_owned(),
            proc_macro: node.proc_macro,
            release: sets(&release_target),
            workspace: sets(&workspace_target),
            differing: differing.get(key).cloned().unwrap_or_default(),
        });
    }
    let sources = Disk { root: workspace.root.clone(), merge_base };
    Ok(decide::needed(&workspace, &changed, &crates, &sources))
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
        found.into_iter().map(|inner| format!("{}/{inner}", krate.dir)).collect()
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
