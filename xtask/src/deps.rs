//! `cargo xtask deps [--try <crate>]`: nhịp nâng thư viện (G2).
//!
//! Không cờ: báo cáo, không sửa gì.
//! 1. Thư viện ở `[workspace.dependencies]` có bản lớn mới hơn bản đang ghim (tra crates.io bằng `cargo info`, chạy
//!    ngoài workspace để lấy bản mới nhất chứ không phải bản trong `Cargo.lock`). Bản nhỏ / bản vá Dependabot đã lo
//!    (`.github/dependabot.yml`); bản lớn phải có người nâng, nên cần danh sách.
//! 2. Crate có nhiều phiên bản trong `Cargo.lock`, đánh dấu chỗ chính workspace ghim bản cũ hơn (nâng phía mình thì bớt
//!    được một bản); còn lại do thư viện tầng dưới, chờ họ nâng.
//! 3. Cảnh báo RUSTSEC đang bỏ qua ở `deny.toml` (mỗi lần nâng thư viện xem lại; `cargo deny` tự đỏ khi một mục
//!    không còn cần).
//!
//! `--try <crate>`: chạy thử bản lớn mới nhất của `<crate>` trong một git worktree tạm (`target/xtask-deps-try`): sửa
//! phiên bản trong `Cargo.toml` của worktree, `cargo check --workspace --all-targets`, báo số lỗi theo file và vài lỗi
//! đầu — "chỗ vỡ" để ước lượng việc nâng. Không đụng checkout đang làm; worktree bị xoá khi xong.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

/// Một thư viện khai ở `[workspace.dependencies]` với số phiên bản (bỏ qua crate theo đường dẫn).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub name: String,
    /// Yêu cầu phiên bản như viết trong `Cargo.toml` (`"1.29"`, `"=0.8.4"`).
    pub requirement: String,
}

/// Đọc `[workspace.dependencies]` của `Cargo.toml` gốc: dòng `tên = "x.y"` hay `tên = { version = "x.y", … }`.
pub fn workspace_dependencies(manifest: &str) -> Vec<Dependency> {
    let mut inside = false;
    let mut found = Vec::new();
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == "[workspace.dependencies]";
            continue;
        }
        if !inside || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else { continue };
        let name = name.trim().trim_matches('"');
        let value = value.trim();
        let requirement = if let Some(rest) = value.strip_prefix('"') {
            rest.split('"').next()
        } else if value.starts_with('{') && !value.contains("path") {
            value.split("version").nth(1).and_then(|rest| rest.split('"').nth(1))
        } else {
            None
        };
        if let Some(requirement) = requirement {
            found.push(Dependency { name: name.to_owned(), requirement: requirement.to_owned() });
        }
    }
    found
}

/// "Bản lớn" theo quy ước của Cargo: `1.29` → `1`; `0.8.4` → `0.8`; `0.0.3` → `0.0.3`. Bỏ toán tử (`=`, `^`, `~`).
pub fn major(version: &str) -> String {
    let version = version.trim_start_matches(['=', '^', '~', '>', '<', ' ']);
    let parts: Vec<&str> = version.split('.').collect();
    match parts.as_slice() {
        ["0", "0", patch, ..] => format!("0.0.{patch}"),
        ["0", minor, ..] => format!("0.{minor}"),
        [major, ..] => (*major).to_owned(),
        [] => String::new(),
    }
}

/// Đổi yêu cầu phiên bản của `name` trong `[workspace.dependencies]` thành `version` (giữ feature và phần còn lại).
pub fn with_version(manifest: &str, name: &str, version: &str) -> Option<String> {
    let mut inside = false;
    let mut changed = false;
    let mut out = String::with_capacity(manifest.len());
    for line in manifest.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == "[workspace.dependencies]";
        }
        let key = trimmed.split_once('=').map(|(key, _)| key.trim().trim_matches('"'));
        if inside && !changed && key == Some(name) {
            let old = workspace_dependencies(&format!("[workspace.dependencies]\n{trimmed}"));
            if let Some(dependency) = old.first() {
                out.push_str(&line.replacen(
                    &format!("\"{}\"", dependency.requirement),
                    &format!("\"{version}\""),
                    1,
                ));
                changed = true;
                continue;
            }
        }
        out.push_str(line);
    }
    changed.then_some(out)
}

/// Các phiên bản của mỗi crate trong `Cargo.lock` (chỉ crate có từ hai bản).
pub fn duplicates(lock: &str) -> BTreeMap<String, Vec<String>> {
    let mut versions: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut name: Option<String> = None;
    for line in lock.lines() {
        if line == "[[package]]" {
            name = None;
        } else if let Some(value) = line.strip_prefix("name = ") {
            name = Some(value.trim_matches('"').to_owned());
        } else if let (Some(value), Some(current)) = (line.strip_prefix("version = "), &name) {
            versions.entry(current.clone()).or_default().push(value.trim_matches('"').to_owned());
        }
    }
    versions.retain(|_, list| list.len() > 1);
    versions
}

/// Mã các cảnh báo đang bỏ qua ở `deny.toml` và lý do.
pub fn ignored_advisories(deny: &str) -> Vec<(String, String)> {
    deny.lines()
        .filter_map(|line| {
            let id = line.split("id = \"").nth(1)?.split('"').next()?;
            let reason = line.split("reason = \"").nth(1).and_then(|rest| rest.split('"').next());
            Some((id.to_owned(), reason.unwrap_or_default().to_owned()))
        })
        .collect()
}

/// Bản mới nhất của `name` trên crates.io (`cargo info`, chạy ngoài workspace).
fn latest(name: &str) -> Result<String, String> {
    let output = Command::new("cargo")
        .args(["info", "--quiet", name])
        .current_dir(std::env::temp_dir())
        .output()
        .map_err(|error| format!("cannot run cargo info: {error}"))?;
    if !output.status.success() {
        return Err(format!("cargo info {name} failed"));
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("version: "))
        .map(|version| version.split_whitespace().next().unwrap_or_default().to_owned())
        .ok_or_else(|| format!("cargo info {name}: no version line"))
}

/// Báo cáo (không cờ).
pub fn report(root: &Path) -> Result<(), String> {
    let read = |file: &str| {
        std::fs::read_to_string(root.join(file)).map_err(|error| format!("{file}: {error}"))
    };
    let manifest = read("Cargo.toml")?;
    let lock = read("Cargo.lock")?;
    let dependencies = workspace_dependencies(&manifest);

    println!(
        "Major versions behind (workspace.dependencies; try one with `cargo xtask deps --try <crate>`):"
    );
    let mut behind = 0;
    for dependency in &dependencies {
        match latest(&dependency.name) {
            // Bản thử (`0.24.0-dev.3`) không tính: chưa nâng được.
            Ok(latest)
                if !latest.contains('-') && major(&latest) != major(&dependency.requirement) =>
            {
                behind += 1;
                println!("  {:<28} {:>12} -> {latest}", dependency.name, dependency.requirement);
            }
            Ok(_) => {}
            Err(error) => println!("  {:<28} ? ({error})", dependency.name),
        }
    }
    if behind == 0 {
        println!("  none");
    }

    let duplicated = duplicates(&lock);
    println!("\nCrates with several versions in Cargo.lock ({}):", duplicated.len());
    for (name, versions) in &duplicated {
        let ours = dependencies.iter().find(|dependency| dependency.name == *name);
        let note = match ours {
            Some(dependency) => {
                let pinned = major(&dependency.requirement);
                let newest = versions
                    .iter()
                    .map(|version| major(version))
                    .max_by(|a, b| compare_versions(a, b));
                if newest.as_deref() == Some(pinned.as_str()) {
                    "  (ours is the newest; a dependency lags)"
                } else {
                    "  (OURS lags: raising it removes a copy)"
                }
            }
            None => "",
        };
        println!("  {:<28} {}{note}", name, versions.join(", "));
    }

    let ignored = ignored_advisories(&read("deny.toml")?);
    println!("\nAdvisories ignored in deny.toml ({}): recheck on every upgrade", ignored.len());
    for (id, reason) in ignored {
        let short: String = reason.chars().take(110).collect();
        println!("  {id}: {short}");
    }
    Ok(())
}

// So hai chuỗi phiên bản theo từng phần số (`0.10` > `0.9`).
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |version: &str| -> Vec<u64> {
        version.split('.').map(|part| part.parse().unwrap_or(0)).collect()
    };
    parts(a).cmp(&parts(b))
}

/// `--try <crate>`: chạy thử bản lớn mới nhất trong worktree tạm, báo chỗ vỡ.
pub fn try_major(root: &Path, name: &str) -> Result<(), String> {
    let manifest = std::fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|error| format!("Cargo.toml: {error}"))?;
    let dependency = workspace_dependencies(&manifest)
        .into_iter()
        .find(|dependency| dependency.name == name)
        .ok_or_else(|| format!("{name} is not in [workspace.dependencies]"))?;
    let latest = latest(name)?;
    if latest.contains('-') || major(&latest) == major(&dependency.requirement) {
        println!("{name}: no stable major after {} (latest {latest})", dependency.requirement);
        return Ok(());
    }
    let worktree = root.join("target").join("xtask-deps-try");
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .map_err(|error| format!("git: {error}"))
    };
    if worktree.exists() {
        let _ = git(&["worktree", "remove", "--force", &worktree.to_string_lossy()]);
    }
    if !git(&["worktree", "add", "--detach", &worktree.to_string_lossy(), "HEAD"])?.success() {
        return Err("git worktree add failed".to_owned());
    }
    let outcome = (|| {
        let edited = with_version(&manifest, name, &latest)
            .ok_or_else(|| format!("cannot edit the version of {name}"))?;
        std::fs::write(worktree.join("Cargo.toml"), edited)
            .map_err(|error| format!("Cargo.toml: {error}"))?;
        println!(
            "{name}: {} -> {latest}; cargo check --workspace --all-targets …",
            dependency.requirement
        );
        // Dùng chung thư mục target với checkout chính: thư viện không đổi khỏi dựng lại.
        let output = Command::new("cargo")
            .args([
                "check",
                "--workspace",
                "--all-targets",
                "--keep-going",
                "--message-format=short",
            ])
            .env("CARGO_TARGET_DIR", root.join("target"))
            .current_dir(&worktree)
            .output()
            .map_err(|error| format!("cannot run cargo check: {error}"))?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        Ok::<_, String>(summarize(&stderr, &worktree.to_string_lossy()))
    })();
    let _ = git(&["worktree", "remove", "--force", &worktree.to_string_lossy()]);
    let (errors, by_file, first) = outcome?;
    if errors == 0 {
        println!(
            "{name} {latest}: the workspace compiles; run the tests (./gate.sh) on a branch to finish."
        );
        return Ok(());
    }
    println!("{name} {latest}: {errors} error(s) in {} file(s):", by_file.len());
    for (file, count) in &by_file {
        println!("  {count:>4}  {file}");
    }
    println!("First errors:");
    for line in first {
        println!("  {line}");
    }
    Ok(())
}

/// Từ đầu ra `--message-format=short`: số lỗi, số lỗi theo file (đường dẫn tương đối) và tối đa 20 lỗi đầu.
pub fn summarize(stderr: &str, worktree: &str) -> (usize, BTreeMap<String, usize>, Vec<String>) {
    let prefix = format!("{}/", worktree.trim_end_matches('/'));
    let mut by_file = BTreeMap::new();
    let mut first = Vec::new();
    let mut errors = 0;
    for line in stderr.lines() {
        let line = line.strip_prefix(&prefix).unwrap_or(line);
        let Some((location, rest)) = line.split_once(": error") else { continue };
        errors += 1;
        let file = location.split(':').next().unwrap_or(location).to_owned();
        *by_file.entry(file).or_insert(0) += 1;
        if first.len() < 20 {
            first.push(format!("{location}: error{rest}"));
        }
    }
    (errors, by_file, first)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"[workspace]
members = ["a"]

[workspace.dependencies]
autoxide-kernel = { path = "crates/kernel", version = "0.21.0" }
# comment = "1.0"
serde = { version = "1.0", features = ["derive"] }
sha2 = "0.10"
matchit = "=0.8.4"

[profile.dev]
opt-level = "1"
"#;

    #[test]
    fn doc_thu_vien_cua_workspace_bo_crate_theo_duong_dan() {
        let names: Vec<(String, String)> = workspace_dependencies(MANIFEST)
            .into_iter()
            .map(|dependency| (dependency.name, dependency.requirement))
            .collect();
        assert_eq!(
            names,
            [
                ("serde".to_owned(), "1.0".to_owned()),
                ("sha2".to_owned(), "0.10".to_owned()),
                ("matchit".to_owned(), "=0.8.4".to_owned()),
            ]
        );
    }

    #[test]
    fn ban_lon_theo_quy_uoc_cargo() {
        assert_eq!(major("1.29"), "1");
        assert_eq!(major("0.10.7"), "0.10");
        assert_eq!(major("=0.8.4"), "0.8");
        assert_eq!(major("0.0.3"), "0.0.3");
        assert_eq!(major("2"), "2");
        assert_eq!(compare_versions("0.10", "0.9"), std::cmp::Ordering::Greater);
    }

    #[test]
    fn doi_phien_ban_giu_feature_va_chi_trong_workspace_dependencies() {
        let edited = with_version(MANIFEST, "serde", "2.0.1").unwrap();
        assert!(edited.contains(r#"serde = { version = "2.0.1", features = ["derive"] }"#));
        assert!(edited.contains(r#"opt-level = "1""#));
        let edited = with_version(MANIFEST, "sha2", "0.11.1").unwrap();
        assert!(edited.contains("sha2 = \"0.11.1\"\n"));
        assert!(with_version(MANIFEST, "missing", "1").is_none());
    }

    #[test]
    fn crate_trung_phien_ban_trong_lock() {
        let lock = "[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"b\"\nversion = \
                    \"0.1.0\"\n\n[[package]]\nname = \"b\"\nversion = \"0.2.0\"\n";
        let found = duplicates(lock);
        assert_eq!(found.len(), 1);
        assert_eq!(found["b"], ["0.1.0", "0.2.0"]);
    }

    #[test]
    fn canh_bao_bo_qua_va_tom_tat_loi() {
        let deny = r#"ignore = [
  { id = "RUSTSEC-2023-0071", reason = "rsa: only public keys" },
]"#;
        assert_eq!(
            ignored_advisories(deny),
            [("RUSTSEC-2023-0071".to_owned(), "rsa: only public keys".to_owned())]
        );
        let stderr = "/w/t/crates/a/src/lib.rs:3:5: error[E0425]: cannot find x\n\
                      /w/t/crates/a/src/lib.rs:9:1: error[E0308]: mismatched types\n\
                      warning: unused\n\
                      error: could not compile `a`\n";
        let (errors, by_file, first) = summarize(stderr, "/w/t");
        assert_eq!(errors, 2);
        assert_eq!(by_file["crates/a/src/lib.rs"], 2);
        assert_eq!(first[0], "crates/a/src/lib.rs:3:5: error[E0425]: cannot find x");
    }
}
