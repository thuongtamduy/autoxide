//! Sẵn sàng cho crates.io (giai đoạn 2). Hai phần:
//!
//! - Luật `publish-ready` của `cargo xtask check` ([`check`]): rẻ, đọc manifest — mỗi crate sẽ đăng có đủ
//!   metadata crates.io đòi, và phụ thuộc nội bộ ở `[workspace.dependencies]` ghim đúng phiên bản của
//!   workspace (đổi `version` mà quên các dòng đó thì gate đỏ, không phải tới lúc đăng mới biết).
//! - `cargo xtask publish-check [--no-verify]` ([`run`]): `cargo package` cho mọi crate sẽ đăng — đóng gói
//!   đúng như `cargo publish`, rồi (trừ khi `--no-verify`) build từng gói từ bản đã đóng, tức là thứ người
//!   dùng crates.io nhận được. Build lại cả workspace nên lâu: chạy lúc phát hành, không trong gate.
//!
//! Không lệnh nào ở đây đăng gì lên crates.io.

use std::path::Path;
use std::process::Command;

use crate::boundaries::Violation;
use crate::workspace::Workspace;

/// Crate không bao giờ đăng: công cụ nội bộ và module mẫu.
pub const UNPUBLISHED: [&str; 2] = ["xtask", "autoxide-notes"];

/// Dòng mỗi crate sẽ đăng phải có trong `Cargo.toml` (thừa hưởng từ `[workspace.package]`).
const INHERITED: [&str; 4] = ["repository", "readme", "keywords", "categories"];

/// Luật `publish-ready` trên workspace ở đĩa.
pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let root_manifest = read(&workspace.root.join("Cargo.toml"))?;
    let version = crate::semver::workspace_version(&workspace.root)?;
    let mut violations = check_internal_versions(&root_manifest, &version);
    for package in &workspace.packages {
        let manifest = read(&workspace.root.join(&package.dir).join("Cargo.toml"))?;
        if UNPUBLISHED.contains(&package.name.as_str()) {
            violations.extend(check_unpublished(&package.dir, &manifest));
            continue;
        }
        violations.extend(check_metadata(&package.dir, &manifest));
    }
    Ok(violations)
}

/// Mỗi crate nội bộ ở `[workspace.dependencies]` (trừ crate không đăng) có `version = "=<phiên bản
/// workspace>"` cạnh `path`.
pub fn check_internal_versions(root_manifest: &str, version: &str) -> Vec<Violation> {
    let expected = format!("version = \"={version}\"");
    let mut violations = Vec::new();
    for (index, line) in root_manifest.lines().enumerate() {
        let Some((name, value)) = line.split_once(" = ") else {
            continue;
        };
        if !name.starts_with("autoxide-") || !value.contains("path = ") {
            continue;
        }
        if UNPUBLISHED.contains(&name) {
            if value.contains("version") {
                violations.push(Violation {
                    rule: "publish-ready",
                    location: format!("Cargo.toml:{}", index + 1),
                    message: format!(
                        "`{name}` is never published: its workspace dependency must have no \
                         `version`, so that cargo drops it from published manifests"
                    ),
                });
            }
        } else if !value.contains(&expected) {
            violations.push(Violation {
                rule: "publish-ready",
                location: format!("Cargo.toml:{}", index + 1),
                message: format!(
                    "`{name}` must be `{{ path = \"…\", {expected} }}`: crates.io needs a version \
                     on every dependency, and the crates are released together"
                ),
            });
        }
    }
    violations
}

/// Metadata crates.io đòi hay hiện: mô tả riêng của crate và các dòng thừa hưởng từ workspace.
pub fn check_metadata(dir: &str, manifest: &str) -> Vec<Violation> {
    let mut missing: Vec<String> = INHERITED
        .iter()
        .filter(|key| !manifest.contains(&format!("{key}.workspace = true")))
        .map(|key| format!("`{key}.workspace = true`"))
        .collect();
    if !manifest.lines().any(|line| line.starts_with("description = \"")) {
        missing.insert(0, "`description = \"…\"`".to_owned());
    }
    if missing.is_empty() {
        return Vec::new();
    }
    vec![Violation {
        rule: "publish-ready",
        location: format!("{dir}/Cargo.toml"),
        message: format!("add {} (metadata crates.io shows)", missing.join(", ")),
    }]
}

/// Crate không đăng tự khai `publish = false`: workspace khai `publish = true` (release.yml đăng cả workspace),
/// nên thiếu dòng này thì `cargo publish --workspace` gõ tay sẽ đăng nhầm nó.
pub fn check_unpublished(dir: &str, manifest: &str) -> Vec<Violation> {
    if manifest.lines().any(|line| line.trim() == "publish = false") {
        return Vec::new();
    }
    vec![Violation {
        rule: "publish-ready",
        location: format!("{dir}/Cargo.toml"),
        message: "this crate is never published: write `publish = false` under [package] (the \
                  workspace says `publish = true`)"
            .to_owned(),
    }]
}

/// `cargo package` cho mọi crate sẽ đăng. `verify`: build từng gói từ bản đã đóng.
///
/// `--allow-dirty`: kiểm cả thay đổi chưa commit (lệnh chạy trên máy người phát triển lẫn CI).
pub fn run(root: &Path, verify: bool) -> Result<(), String> {
    forget_local_registries();
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let mut command = Command::new(&cargo);
    // `--exclude-lockfile`: gói thư viện trên crates.io không dùng lock file của mình; bỏ nó thì bản
    // build thử dùng phiên bản thư viện mới nhất hợp lệ — đúng thứ người phụ thuộc vào crate nhận được.
    command
        .current_dir(root)
        .env("CARGO_TARGET_DIR", root.join("target/publish-check/target"))
        .args(["package", "--workspace", "--exclude-lockfile", "--allow-dirty"]);
    for name in UNPUBLISHED {
        command.args(["--exclude", name]);
    }
    if !verify {
        command.arg("--no-verify");
    }
    let status =
        command.status().map_err(|error| format!("cannot run `{cargo} package`: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("`cargo package` failed: the crates are not ready for crates.io (see above)".to_owned())
    }
}

/// Xoá bản giải nén cũ của các gói từ registry TẠM mà `cargo package` dựng (`target/…/tmp-registry`).
///
/// Cargo giữ bản giải nén của mỗi gói theo tên và phiên bản ở `$CARGO_HOME/registry/{src,cache,index}`;
/// registry tạm là thư mục trên đĩa nên thư mục của nó ở đó không có tên máy chủ (`-<băm>`). Lần chạy sau
/// đóng gói lại `autoxide-kernel` CÙNG phiên bản với mã nguồn đã khác, nhưng cargo dùng lại bản giải nén cũ —
/// các crate phụ thuộc bị build với kernel cũ và báo lỗi không có thật (đã gặp). Lỗi xoá thì bỏ qua: thư mục
/// không có là bình thường.
fn forget_local_registries() {
    let home = std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".cargo")));
    let Some(home) = home else {
        return;
    };
    for part in ["src", "cache", "index"] {
        let Ok(entries) = std::fs::read_dir(home.join("registry").join(part)) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with('-') {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phu_thuoc_noi_bo_phai_ghim_dung_phien_ban() {
        let manifest = "[workspace.dependencies]\n\
            autoxide-kernel = { path = \"crates/kernel\", version = \"=0.17.0\" }\n\
            autoxide-auth = { path = \"modules/auth\" }\n\
            autoxide-mail = { path = \"modules/mail\", version = \"=0.16.0\" }\n\
            autoxide-notes = { path = \"modules/notes\" }\n\
            tokio = { version = \"1\" }\n";
        let found: Vec<String> = check_internal_versions(manifest, "0.17.0")
            .into_iter()
            .map(|violation| violation.location)
            .collect();
        assert_eq!(found, ["Cargo.toml:3", "Cargo.toml:4"]);
    }

    #[test]
    fn crate_khong_dang_thi_khong_co_phien_ban() {
        let manifest = "autoxide-notes = { path = \"modules/notes\", version = \"=0.17.0\" }\n";
        assert_eq!(check_internal_versions(manifest, "0.17.0").len(), 1);
    }

    #[test]
    fn crate_khong_dang_phai_tu_khai_publish_false() {
        assert_eq!(check_unpublished("xtask", "[package]\npublish = false\n"), Vec::new());
        assert_eq!(check_unpublished("modules/notes", "publish.workspace = true\n").len(), 1);
    }

    #[test]
    fn metadata_thieu_duoc_neu_ten() {
        let good = "description = \"x\"\nrepository.workspace = true\nreadme.workspace = true\n\
                    keywords.workspace = true\ncategories.workspace = true\n";
        assert_eq!(check_metadata("crates/kernel", good), Vec::new());
        let bad = check_metadata("crates/kernel", "repository.workspace = true\n");
        assert_eq!(bad.len(), 1);
        assert!(bad[0].message.contains("`description = \"…\"`"), "{}", bad[0].message);
        assert!(bad[0].message.contains("`readme.workspace = true`"));
        assert!(!bad[0].message.contains("`repository.workspace"));
    }
}
