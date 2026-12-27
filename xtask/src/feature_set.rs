//! Luật `feature-set`: `cargo … -p <crate>` dựng thư viện với đúng bộ feature mà `cargo … --workspace` dùng.
//!
//! Cargo gộp feature theo phạm vi lệnh. Một feature chỉ crate A bật thì lệnh `-p B` không thấy, nên thư viện đó và mọi thứ
//! đứng trên nó (gồm cả kernel) bị dựng lại, tốn vài phút mỗi lần đổi lệnh. Tuỳ chọn `feature-unification` của cargo làm
//! việc này nhưng chỉ có ở nightly; trên stable thì `crates/features` khai hợp của các feature và luật này giữ cho nó đủ.
//!
//! Kiểm ba điều, chỉ bằng `cargo tree` (không biên dịch):
//! - `test` / `check --all-targets -p <crate>` (có dev-dependency) của mọi crate: mọi crate khác nó trong cây cùng feature
//!   với bản cả workspace;
//! - `check --lib -p <module>` (`cargo autoxide check`) và binary phát hành (không dev-dependency): thư viện ngoài cùng
//!   feature. Crate của repo thì khác có chủ ý — kernel không có `testing`;
//! - mỗi dòng của `crates/features` còn có thư viện khác dùng, để dòng thừa không giữ một thư viện đã bỏ ở lại cây.
//!
//! Phía máy dựng (macro thủ tục, build script) và phía đích có bộ feature riêng nên so riêng từng phía. `--target` cố định:
//! có nó thì `cargo tree` mới tách crate của hai phía thành hai nút, và kết quả như nhau trên mọi máy.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use autoxide_cli::boundaries::Violation;
use autoxide_cli::workspace::{Role, Workspace, cargo_plain};

const RULE: &str = "feature-set";
const MANIFEST: &str = "crates/features/Cargo.toml";
const FEATURES_CRATE: &str = "autoxide-features";
const TARGET: &str = "x86_64-unknown-linux-gnu";
/// Có dev-dependency (`test`, `check --all-targets`) và không có (binary, `check --lib`).
const WITH_DEV: &str = "normal,build,dev";
const WITHOUT_DEV: &str = "normal,build";

type Features = BTreeSet<String>;

/// Một bản dựng của crate: `<tên> v<bản>` và phía (macro / build script chạy trên máy dựng hay mã đích).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    package: String,
    host: bool,
}

impl Key {
    fn name(&self) -> &str {
        self.package.split(' ').next().unwrap_or_default()
    }
}

#[derive(Debug, Default)]
struct Tree {
    features: BTreeMap<Key, Features>,
    /// `<tên> v<bản>` → tên các crate phụ thuộc thẳng vào nó (cả hai phía).
    parents: BTreeMap<String, BTreeSet<String>>,
}

pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let (whole, trees) = std::thread::scope(|scope| {
        // Mỗi lệnh khoảng 0,3 giây và độc lập với nhau: chạy cùng lúc.
        let whole = scope.spawn(|| load(&["--workspace"], WITH_DEV));
        let mut running = Vec::new();
        for package in &workspace.packages {
            // Crate chỉ để bật feature: không có mã hay test, không ai dựng riêng.
            if package.name == FEATURES_CRATE {
                continue;
            }
            let name = package.name.as_str();
            running.push((name, true, scope.spawn(move || load(&["-p", name], WITH_DEV))));
            if matches!(package.role, Role::Module | Role::App) {
                running.push((name, false, scope.spawn(move || load(&["-p", name], WITHOUT_DEV))));
            }
        }
        let join = |handle: std::thread::ScopedJoinHandle<'_, Result<Tree, String>>| {
            handle.join().map_err(|_| "a thread reading `cargo tree` stopped".to_owned())?
        };
        let trees: Result<Vec<_>, String> =
            running.into_iter().map(|(name, dev, handle)| Ok((name, dev, join(handle)?))).collect();
        Ok::<_, String>((join(whole)?, trees?))
    })?;
    let members: BTreeSet<&str> = workspace.packages.iter().map(|p| p.name.as_str()).collect();
    let mut violations = differences(&whole, &trees, &members);
    violations.extend(unused_lines(&whole));
    Ok(violations)
}

fn tree_command(selection: &[&str], edges: &str) -> Command {
    let mut command = cargo_plain();
    command
        .args(["tree", "--quiet", "--locked", "--charset", "ascii", "--target", TARGET])
        .args(["-f", "{p}|{f}", "-e", edges])
        .args(selection);
    command
}

fn load(selection: &[&str], edges: &str) -> Result<Tree, String> {
    let output = tree_command(selection, edges)
        .output()
        .map_err(|error| format!("cannot run cargo tree: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo tree {} failed: {}",
            selection.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse(&String::from_utf8_lossy(&output.stdout))
}

/// Đọc cây in thụt lề của `cargo tree --charset ascii`: mỗi cấp 4 ký tự; dòng `[build-dependencies]` mở phần phụ thuộc
/// của build script của crate ngay trên nó.
fn parse(output: &str) -> Result<Tree, String> {
    let mut tree = Tree::default();
    // Đường từ gốc tới dòng đang đọc: (tên, ở phía máy dựng?, phần con đang đọc là của build script?).
    let mut path: Vec<(String, bool, bool)> = Vec::new();
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        let rest = line.trim_start_matches(['|', '`', '-', ' ']);
        let depth = (line.len() - rest.len()) / 4;
        if rest.starts_with('[') {
            // Tiêu đề thụt bằng crate chứa nó (`- tên` in sau phần thụt của cấp đó).
            path.truncate(depth + 1);
            if let Some(owner) = path.last_mut() {
                owner.2 = rest == "[build-dependencies]";
            }
            continue;
        }
        let (head, features) =
            rest.split_once('|').ok_or_else(|| format!("unexpected `cargo tree` line: {line}"))?;
        let mut words = head.split(' ');
        let (Some(name), Some(version)) = (words.next(), words.next()) else {
            return Err(format!("unexpected `cargo tree` line: {line}"));
        };
        path.truncate(depth);
        let parent = path.last();
        if depth > 0 && parent.is_none() {
            return Err(format!("unexpected indentation of `cargo tree`: {line}"));
        }
        let host = head.contains("(proc-macro)")
            || parent.is_some_and(|(_, host, build_script)| *host || *build_script);
        let package = format!("{name} {version}");
        if let Some((parent, ..)) = parent {
            tree.parents.entry(package.clone()).or_default().insert(parent.clone());
        }
        let features = features.strip_suffix(" (*)").unwrap_or(features);
        tree.features.insert(
            Key { package, host },
            features.split(',').filter(|f| !f.is_empty()).map(str::to_owned).collect(),
        );
        path.push((name.to_owned(), host, false));
    }
    Ok(tree)
}

/// Crate mà lệnh `-p` dựng với bộ feature khác bản cả workspace, gộp theo crate và phần thiếu.
fn differences(
    whole: &Tree,
    trees: &[(&str, bool, Tree)],
    members: &BTreeSet<&str>,
) -> Vec<Violation> {
    let mut found: BTreeMap<(&Key, Vec<&str>), BTreeSet<&str>> = BTreeMap::new();
    for (selected, with_dev, tree) in trees {
        for (key, features) in &tree.features {
            let own = key.name() == *selected;
            if own || (!with_dev && members.contains(key.name())) {
                continue;
            }
            let Some(expected) = whole.features.get(key) else { continue };
            // Cây của `-p` là một phần của cây cả workspace nên feature chỉ có thể thiếu, không thể thừa.
            let missing: Vec<&str> = expected.difference(features).map(String::as_str).collect();
            if !missing.is_empty() {
                found.entry((key, missing)).or_default().insert(selected);
            }
        }
    }
    found
        .into_iter()
        .map(|((key, missing), selected)| Violation {
            rule: RULE,
            location: MANIFEST.to_owned(),
            message: format!(
                "`{}`{} is built without feature(s) `{}` by `-p {}` but with them by `--workspace`: every such command \
                 rebuilds it and all that depends on it",
                key.package,
                if key.host { " (for macros and build scripts)" } else { "" },
                missing.join("`, `"),
                selected.into_iter().collect::<Vec<_>>().join("`, `-p "),
            ),
        })
        .collect()
}

/// Dòng của `crates/features` mà không crate nào khác còn phụ thuộc.
fn unused_lines(whole: &Tree) -> Vec<Violation> {
    whole
        .parents
        .iter()
        .filter(|(_, parents)| parents.len() == 1 && parents.contains(FEATURES_CRATE))
        .map(|(package, _)| Violation {
            rule: RULE,
            location: MANIFEST.to_owned(),
            message: format!("nothing else depends on `{package}`: remove its line, or give it the version the tree uses"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: &str = "\
app v1.0.0 (/repo/crates/app)|
|-- autoxide-features v1.0.0 (/repo/crates/features)|
|   |-- gone v0.1.0|
|   `-- reqwest v0.13.5|blocking,rustls
|-- kernel v1.0.0 (/repo/crates/kernel)|testing
|   |-- reqwest v0.13.5|blocking,rustls (*)
|   `-- serde_derive v1.0.0 (proc-macro)|
|       `-- syn v3.0.10|full,visit
|   [build-dependencies]
|   `-- cc v1.0.0|parallel
|       `-- syn v3.0.10|full,visit (*)
|-- syn v3.0.10|full
[dev-dependencies]
`-- proptest v1.0.0|std

cli v1.0.0 (/repo/crates/cli)|
`-- syn v3.0.10|full (*)
";

    fn key(package: &str, host: bool) -> Key {
        Key { package: package.to_owned(), host }
    }

    fn set(features: &[&str]) -> Features {
        features.iter().map(|&feature| feature.to_owned()).collect()
    }

    #[test]
    fn tach_phia_may_dung_khoi_phia_dich() {
        let tree = parse(WHOLE).unwrap();
        assert_eq!(tree.features[&key("syn v3.0.10", true)], set(&["full", "visit"]));
        assert_eq!(tree.features[&key("syn v3.0.10", false)], set(&["full"]));
        // Phụ thuộc của build script ở phía máy dựng; phần `[dev-dependencies]` của gốc trở lại phía đích.
        assert!(tree.features.contains_key(&key("cc v1.0.0", true)));
        assert!(!tree.features.contains_key(&key("cc v1.0.0", false)));
        assert!(tree.features.contains_key(&key("proptest v1.0.0", false)));
        assert_eq!(tree.parents["proptest v1.0.0"], ["app".to_owned()].into());
        assert_eq!(tree.parents["cc v1.0.0"], ["kernel".to_owned()].into());
    }

    // CI đặt `CARGO_TERM_COLOR=always`: cargo chèn mã màu cả vào phần thụt lề. Lệnh phải in chữ trơn dù có biến đó.
    //
    // Chỉ xem câu lệnh, không chạy: `cargo tree` cần gói trong `~/.cargo`, mà máy CI chạy test từ archive thì không có —
    // nó phải tải từ mạng, nên test từng đỏ lẻ tẻ theo mạng. Lệnh thật vẫn chạy trong `cargo xtask check` ở job lint, cũng
    // với `CARGO_TERM_COLOR=always`; ở đó dòng có mã màu làm `parse` báo lỗi (dòng đầu của test này).
    #[test]
    fn doc_duoc_khi_moi_truong_bat_mau() {
        assert!(parse("app v1.0.0|\n\u{1b}[2m|--\u{1b}[0m syn v3.0.10|full\n").is_err());
        let command = tree_command(&["-p", "autoxide-macros"], WITH_DEV);
        let arguments: Vec<_> = command.get_args().filter_map(|one| one.to_str()).collect();
        // Cờ của `cargo` đứng trước lệnh con và thắng mọi biến môi trường.
        assert_eq!(arguments[..3], ["--color", "never", "tree"]);
        let removed: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .filter_map(|(name, _)| name.to_str())
            .collect();
        for name in ["CARGO_TERM_COLOR", "CLICOLOR_FORCE", "FORCE_COLOR"] {
            assert!(removed.contains(&name), "{name}: {removed:?}");
        }
    }

    #[test]
    fn bao_feature_thieu_theo_tung_phia() {
        let whole = parse(WHOLE).unwrap();
        let members = ["app", "cli", "kernel", FEATURES_CRATE].into();
        let kernel = "kernel v1.0.0 (/repo/crates/kernel)|\n\
                      |-- reqwest v0.13.5|rustls\n\
                      `-- serde_derive v1.0.0 (proc-macro)|\n    `-- syn v3.0.10|full\n";
        let app = "app v1.0.0 (/repo/crates/app)|\n`-- kernel v1.0.0 (/repo/crates/kernel)|\n";
        let trees = [
            ("kernel", true, parse(kernel).unwrap()),
            // Cùng cây, không dev-dependency: `kernel` thiếu `testing` là chủ ý (binary phát hành).
            ("app", false, parse(app).unwrap()),
        ];
        let messages: Vec<String> =
            differences(&whole, &trees, &members).into_iter().map(|v| v.message).collect();
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(
            messages[0].starts_with("`reqwest v0.13.5` is built without feature(s) `blocking`")
        );
        assert!(messages[1].starts_with("`syn v3.0.10` (for macros and build scripts)"));
        // Có dev-dependency thì crate của repo cũng phải khớp.
        let trees = [("app", true, parse(app).unwrap())];
        let found = differences(&whole, &trees, &members);
        assert!(
            found.len() == 1 && found[0].message.contains("`testing` by `-p app`"),
            "{found:?}"
        );
    }

    #[test]
    fn bao_dong_khong_con_ai_dung() {
        let found = unused_lines(&parse(WHOLE).unwrap());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("`gone v0.1.0`"));
    }
}
