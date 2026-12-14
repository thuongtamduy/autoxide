//! Bộ feature mà cargo bật cho từng crate ở hai lần dựng: clippy cả workspace (`--all-targets`, gồm dev-dependency)
//! và `clippy -p autoxide` (chỉ dependency thường / build của binary). Đọc bằng `cargo tree`, cùng bộ giải feature
//! (resolver 2) với lần dựng thật.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

/// Một crate trong cây: tên, bộ feature, có phải proc-macro không, thư mục (chỉ crate trong workspace).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    /// Mỗi bản dựng của crate (phía máy dựng và phía đích có thể khác feature) một bộ.
    pub instances: Vec<BTreeSet<String>>,
    pub proc_macro: bool,
    pub path: Option<String>,
}

/// Khoá `"<tên> <bản>"` → crate.
pub type Graph = BTreeMap<String, Node>;

/// Đọc output của `cargo tree --prefix none -f '{p} [{f}]'`: mỗi dòng `tên vX.Y.Z [(proc-macro)] [(đường dẫn)] [f,…]`.
pub fn parse(output: &str) -> Result<Graph, String> {
    let mut graph = Graph::new();
    for line in output.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let line = line.strip_suffix(" (*)").unwrap_or(line);
        let (head, features) = line
            .rsplit_once(" [")
            .and_then(|(head, rest)| Some((head, rest.strip_suffix(']')?)))
            .ok_or_else(|| format!("unexpected `cargo tree` line: {line}"))?;
        let mut words = head.splitn(3, ' ');
        let (Some(name), Some(version)) = (words.next(), words.next()) else {
            return Err(format!("unexpected `cargo tree` line: {line}"));
        };
        let rest = words.next().unwrap_or("");
        let features: BTreeSet<String> =
            features.split(',').filter(|f| !f.is_empty()).map(str::to_owned).collect();
        let key = format!("{name} {}", version.trim_start_matches('v'));
        let node = graph.entry(key).or_insert_with(|| Node {
            name: name.to_owned(),
            instances: Vec::new(),
            proc_macro: rest.contains("(proc-macro)"),
            path: rest
                .split(") (")
                .map(|part| part.trim_matches(['(', ')']))
                .find(|part| part.starts_with('/'))
                .map(str::to_owned),
        });
        if !node.instances.contains(&features) {
            node.instances.push(features);
        }
    }
    Ok(graph)
}

/// Crate của bản phát hành mà feature khác giữa các bản dựng (của hai lần dựng) → các feature không bật ở mọi bản.
pub fn differing(release: &Graph, workspace: &Graph) -> BTreeMap<String, BTreeSet<String>> {
    release
        .iter()
        .filter_map(|(key, node)| {
            let all: Vec<&BTreeSet<String>> = node
                .instances
                .iter()
                .chain(workspace.get(key).into_iter().flat_map(|other| &other.instances))
                .collect();
            let union: BTreeSet<String> = all.iter().flat_map(|set| set.iter().cloned()).collect();
            let diff: BTreeSet<String> = union
                .into_iter()
                .filter(|feature| !all.iter().all(|set| set.contains(feature)))
                .collect();
            (!diff.is_empty()).then(|| (key.clone(), diff))
        })
        .collect()
}

/// Những gì đọc từ cargo cho quyết định.
pub struct Loaded {
    /// Cây đầy đủ của bản dựng binary (mọi crate, cả proc-macro và dependency của build script).
    pub release: Graph,
    /// Cây phía đích (mã liên kết vào binary hay chương trình test) của hai lần dựng.
    pub release_target: Graph,
    pub workspace_target: Graph,
    /// Crate phía đích → feature không bật ở mọi bản dựng.
    pub differing: BTreeMap<String, BTreeSet<String>>,
}

/// Đọc cây của `cargo clippy -p autoxide` và của `cargo clippy --workspace --all-targets`.
///
/// So feature ở phía đích (`-e no-proc-macro`, không dependency của build script): phía máy dựng một crate có thể là
/// bản khác (vd `serde` có `rc` cho proc-macro), không liên kết vào mã được lint. Cây đầy đủ của bản binary cho danh
/// sách crate (kể cả proc-macro).
pub fn load() -> Result<Loaded, String> {
    let run = |args: &[&str]| -> Result<Vec<u8>, String> {
        let output = Command::new(crate::workspace::cargo())
            .args(args)
            .output()
            .map_err(|error| format!("cannot run cargo {}: {error}", args[0]))?;
        if !output.status.success() {
            return Err(format!(
                "cargo {} failed: {}",
                args[0],
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(output.stdout)
    };
    let tree = |args: &[&str]| -> Result<Graph, String> {
        let mut all = vec!["tree", "--locked", "--prefix", "none", "-f", "{p} [{f}]"];
        all.extend_from_slice(args);
        parse(&String::from_utf8_lossy(&run(&all)?))
    };
    let release = tree(&["-p", "autoxide", "-e", "normal,build"])?;
    let release_target = tree(&["-p", "autoxide", "-e", "normal,no-proc-macro"])?;
    let workspace_target = tree(&["--workspace", "-e", "normal,dev,no-proc-macro"])?;
    Ok(Loaded {
        differing: differing(&release_target, &workspace_target),
        release,
        release_target,
        workspace_target,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELEASE: &str = "\
autoxide v0.0.5 (/repo/crates/app) []
autoxide-kernel v0.0.5 (/repo/crates/kernel) [host,unstable]
autoxide-macros v0.0.5 (proc-macro) (/repo/crates/macros) []
opentelemetry_sdk v0.33.1 [logs,metrics]
syn v3.0.10 [full,visit]
tokio v1.48.0 [rt] (*)
";
    const WORKSPACE: &str = "\
autoxide v0.0.5 (/repo/crates/app) []
autoxide-kernel v0.0.5 (/repo/crates/kernel) [host,testing,unstable]
autoxide-macros v0.0.5 (proc-macro) (/repo/crates/macros) []
opentelemetry_sdk v0.33.1 [logs,metrics,testing]
syn v3.0.10 [full,visit]
syn v3.0.10 [full]
tokio v1.48.0 [rt]
proptest v1.12.0 [std]
";

    #[test]
    fn doc_cay_va_tim_feature_khac_nhau() {
        let release = parse(RELEASE).unwrap();
        let workspace = parse(WORKSPACE).unwrap();
        let kernel = &release["autoxide-kernel 0.0.5"];
        assert_eq!(kernel.path.as_deref(), Some("/repo/crates/kernel"));
        assert!(!kernel.proc_macro && release["autoxide-macros 0.0.5"].proc_macro);
        assert_eq!(release["autoxide-macros 0.0.5"].path.as_deref(), Some("/repo/crates/macros"));
        assert!(release["tokio 1.48.0"].path.is_none());
        assert_eq!(workspace["syn 3.0.10"].instances.len(), 2);
        let diff = differing(&release, &workspace);
        let keys: Vec<&str> = diff.keys().map(String::as_str).collect();
        // syn: một bản dựng (phía máy dựng, của dev-dependency) thiếu `visit`.
        assert_eq!(keys, ["autoxide-kernel 0.0.5", "opentelemetry_sdk 0.33.1", "syn 3.0.10"]);
        assert_eq!(diff["syn 3.0.10"], ["visit".to_owned()].into());
        assert_eq!(diff["autoxide-kernel 0.0.5"], ["testing".to_owned()].into());
    }
}
