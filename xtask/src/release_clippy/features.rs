//! Bộ feature mà cargo bật cho từng crate ở hai lần dựng: clippy cả workspace (`--all-targets`, gồm dev-dependency)
//! và `clippy -p autoxide` (chỉ dependency thường / build của binary). Đọc bằng `cargo tree`, cùng bộ giải feature
//! (resolver 2) với lần dựng thật. Cộng đồ thị phụ thuộc (`cargo metadata`) để biết crate nào gọi tới được crate nào.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use serde_json::Value;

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

/// Đồ thị phụ thuộc thường (không dev, không build) của mọi crate, theo khoá `"<tên> <bản>"`.
#[derive(Debug, Default)]
pub struct Deps {
    pub edges: BTreeMap<String, BTreeSet<String>>,
    pub proc_macros: BTreeSet<String>,
    /// Thư mục chứa `Cargo.toml`.
    pub dirs: BTreeMap<String, String>,
}

impl Deps {
    pub fn from_metadata(json: &Value) -> Deps {
        let mut deps = Deps::default();
        let mut keys: BTreeMap<&str, String> = BTreeMap::new();
        for package in json["packages"].as_array().into_iter().flatten() {
            let (Some(id), Some(name), Some(version)) =
                (package["id"].as_str(), package["name"].as_str(), package["version"].as_str())
            else {
                continue;
            };
            let key = format!("{name} {version}");
            let kinds =
                package["targets"].as_array().into_iter().flatten().flat_map(|t| {
                    t["kind"].as_array().into_iter().flatten().filter_map(Value::as_str)
                });
            if kinds.into_iter().any(|kind| kind == "proc-macro") {
                deps.proc_macros.insert(key.clone());
            }
            if let Some(dir) =
                package["manifest_path"].as_str().and_then(|path| path.rsplit_once('/'))
            {
                deps.dirs.insert(key.clone(), dir.0.to_owned());
            }
            keys.insert(id, key);
        }
        for node in json["resolve"]["nodes"].as_array().into_iter().flatten() {
            let Some(from) = node["id"].as_str().and_then(|id| keys.get(id)) else { continue };
            let entry = deps.edges.entry(from.clone()).or_default();
            for dep in node["deps"].as_array().into_iter().flatten() {
                let normal = dep["dep_kinds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|kind| kind["kind"].is_null());
                if let Some(to) = dep["pkg"].as_str().and_then(|id| keys.get(id)).filter(|_| normal)
                {
                    entry.insert(to.clone());
                }
            }
        }
        deps
    }

    /// Crate mà mã của `from` gọi tới được: theo dependency thường, không đi qua crate proc-macro (mã của nó chạy lúc
    /// biên dịch, không liên kết vào `from`; chỉ macro nó xuất tới được). Gồm chính `from`.
    pub fn reach(&self, from: &str) -> BTreeSet<String> {
        let mut seen: BTreeSet<String> = [from.to_owned()].into();
        let mut stack = vec![from.to_owned()];
        while let Some(key) = stack.pop() {
            if self.proc_macros.contains(&key) && key != from {
                continue;
            }
            for next in self.edges.get(&key).into_iter().flatten() {
                if seen.insert(next.clone()) {
                    stack.push(next.clone());
                }
            }
        }
        seen
    }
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
    /// Crate proc-macro của bản dựng binary mà feature khác giữa hai lần dựng.
    pub proc_macros: BTreeMap<String, BTreeSet<String>>,
    pub deps: Deps,
}

/// Đọc cây của `cargo clippy -p autoxide` và của `cargo clippy --workspace --all-targets`, cùng đồ thị phụ thuộc.
///
/// So feature ở phía đích (`-e no-proc-macro`, không dependency của build script): phía máy dựng một crate có thể là
/// bản khác (vd `serde` có `rc` cho proc-macro), không liên kết vào mã được lint. Proc-macro so riêng (cây đầy đủ):
/// feature của chính nó đổi mã nó sinh ra.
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
    let workspace = tree(&["--workspace", "-e", "normal,build,dev"])?;
    let release_target = tree(&["-p", "autoxide", "-e", "normal,no-proc-macro"])?;
    let workspace_target = tree(&["--workspace", "-e", "normal,dev,no-proc-macro"])?;
    let macros: Graph = release
        .iter()
        .filter(|(_, node)| node.proc_macro)
        .map(|(k, n)| (k.clone(), n.clone()))
        .collect();
    let metadata: Value =
        serde_json::from_slice(&run(&["metadata", "--locked", "--format-version", "1"])?)
            .map_err(|error| format!("cargo metadata: {error}"))?;
    Ok(Loaded {
        differing: differing(&release_target, &workspace_target),
        proc_macros: differing(&macros, &workspace),
        release,
        release_target,
        workspace_target,
        deps: Deps::from_metadata(&metadata),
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

    #[test]
    fn di_toi_khong_qua_proc_macro_va_dev_dependency() {
        let json = serde_json::json!({
            "packages": [
                {"id": "k", "name": "kernel", "version": "1.0.0", "manifest_path": "/r/k/Cargo.toml",
                 "targets": [{"kind": ["lib"]}]},
                {"id": "m", "name": "macros", "version": "1.0.0", "manifest_path": "/r/m/Cargo.toml",
                 "targets": [{"kind": ["proc-macro"]}]},
                {"id": "s", "name": "syn", "version": "3.0.0", "manifest_path": "/c/s/Cargo.toml",
                 "targets": [{"kind": ["lib"]}]},
                {"id": "o", "name": "otel", "version": "1.0.0", "manifest_path": "/c/o/Cargo.toml",
                 "targets": [{"kind": ["lib"]}]},
                {"id": "p", "name": "proptest", "version": "1.0.0", "manifest_path": "/c/p/Cargo.toml",
                 "targets": [{"kind": ["lib"]}]}
            ],
            "resolve": {"nodes": [
                {"id": "k", "deps": [
                    {"pkg": "m", "dep_kinds": [{"kind": null}]},
                    {"pkg": "o", "dep_kinds": [{"kind": null}]},
                    {"pkg": "p", "dep_kinds": [{"kind": "dev"}]}
                ]},
                {"id": "m", "deps": [{"pkg": "s", "dep_kinds": [{"kind": null}]}]}
            ]}
        });
        let deps = Deps::from_metadata(&json);
        assert_eq!(deps.dirs["syn 3.0.0"], "/c/s");
        let reach = deps.reach("kernel 1.0.0");
        let names: Vec<&str> = reach.iter().map(String::as_str).collect();
        assert_eq!(names, ["kernel 1.0.0", "macros 1.0.0", "otel 1.0.0"]);
        assert!(deps.reach("macros 1.0.0").contains("syn 3.0.0"));
    }
}
