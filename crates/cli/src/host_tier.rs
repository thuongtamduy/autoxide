//! Luật `host-tier`: hạng nội bộ của kernel (`autoxide_kernel::host::…`, feature `host`) chỉ `autoxide-host` dùng.
//!
//! Phần đó (backup, transfer, rollback của migration) không thuộc hợp đồng và đổi được ở bất kỳ bản nào. Trong workspace
//! cargo gộp feature (binary kéo `autoxide-host`, crate này bật `host`) nên module viết `autoxide_kernel::host::…` vẫn
//! biên dịch được — chỉ đọc chữ mới bắt được. Binary đi qua `autoxide_host::…`; kernel tự test qua feature `host` của
//! testkit (chỉ kernel bật). `cargo autoxide check` áp luật này cho module ngoài repo.

use std::fs;

use crate::boundaries::{Violation, rust_files};
use crate::workspace::{Role, Workspace};

/// Mọi crate trừ kernel (nơi khai), `autoxide-host` (bên dùng duy nhất) và công cụ: không nhắc `autoxide_kernel::host`
/// trong mã (cả test), không bật feature `host` của kernel hay testkit trong `Cargo.toml`.
pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for package in &workspace.packages {
        if matches!(package.role, Role::Kernel | Role::Host | Role::Macros | Role::Tool | Role::Cli)
        {
            continue;
        }
        let dir = workspace.root.join(&package.dir);
        let manifest_path = dir.join("Cargo.toml");
        // Module ngoài repo (`cargo autoxide check`) có thể chưa có `Cargo.toml` trong thư mục tạm: bỏ qua phần đó.
        if let Ok(manifest) = fs::read_to_string(&manifest_path) {
            for index in enables_host(&manifest) {
                violations.push(Violation {
                    rule: "host-tier",
                    location: format!("{}/Cargo.toml:{}", package.dir, index + 1),
                    message: "turns on the `host` feature (the kernel's internal tier): only `autoxide-host` \
                              may"
                        .to_owned(),
                });
            }
        }
        for sub in ["src", "tests", "benches"] {
            let base = dir.join(sub);
            if !base.is_dir() {
                continue;
            }
            for file in rust_files(&base)? {
                // `rust_files` trả đường dẫn dạng `src/…` dù thư mục gốc là gì.
                let relative = file.trim_start_matches("src/");
                let path = base.join(relative);
                let text = fs::read_to_string(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                for index in host_uses(&text) {
                    violations.push(Violation {
                        rule: "host-tier",
                        location: format!("{}/{sub}/{relative}:{}", package.dir, index + 1),
                        message: "`autoxide_kernel::host` is the kernel's internal tier, used only by \
                                  `autoxide-host`: a module uses the stable path, the binary `autoxide_host::…`"
                            .to_owned(),
                    });
                }
            }
        }
    }
    Ok(violations)
}

/// Số dòng (từ 0) nhắc `autoxide_kernel::host`, cả dạng ngoặc `autoxide_kernel::{…, host, …}`; bỏ chú thích `//`.
fn host_uses(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut in_group = false; // đang trong `use autoxide_kernel::{` trải nhiều dòng
    for (index, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or_default();
        let mut hit = code.contains("autoxide_kernel::host");
        if let Some(at) = code.find("autoxide_kernel::{") {
            in_group = true;
            hit |= names_host(&code[at + "autoxide_kernel::{".len()..]);
        } else if in_group {
            hit |= names_host(code);
        }
        if in_group && code.contains(';') {
            in_group = false;
        }
        if hit {
            found.push(index);
        }
    }
    found
}

/// Từ `host` đứng riêng ở cấp đầu của nhóm `use` (`host`, `host::…`, `host as h`), không phải `x::host_of_url`.
fn names_host(code: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices("host").any(|(at, word)| {
        let before = code[..at].trim_end().chars().next_back();
        let after = code[at + word.len()..].chars().next();
        // Cấp đầu: đứng sau `{`, `,` hay đầu dòng — `tenancy::host` là đường khác.
        matches!(before, None | Some('{' | ',')) && !after.is_some_and(is_ident)
    })
}

/// Số dòng (từ 0) của `Cargo.toml` bật feature `host` cho `autoxide-kernel` hay `autoxide-testkit`.
fn enables_host(manifest: &str) -> Vec<usize> {
    manifest
        .lines()
        .enumerate()
        .filter(|(_, line)| {
            let line = line.split('#').next().unwrap_or_default().trim();
            (line.starts_with("autoxide-kernel") || line.starts_with("autoxide-testkit"))
                && line.contains("\"host\"")
        })
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bat_duong_noi_bo_ca_dang_ngoac() {
        let text = "use autoxide_kernel::host::backup;\n\
                    use autoxide_kernel::{error::Error, host as h};\n\
                    use autoxide_kernel::{\n    db,\n    host::transfer,\n};\n\
                    use autoxide_kernel::tenancy::domains::host_of_url;\n\
                    use autoxide_kernel::{tenancy::host};\n\
                    // autoxide_kernel::host trong chú thích\n\
                    use autoxide_host::backup;\n";
        assert_eq!(host_uses(text), [0, 1, 4]);
    }

    #[test]
    fn bat_feature_host_cua_kernel_va_testkit() {
        let manifest = "[dependencies]\nautoxide-kernel = { workspace = true, features = [\"host\"] }\n\
                        [dev-dependencies]\nautoxide-testkit = { workspace = true, features = [\"unstable\", \"host\"] }\n\
                        autoxide-host.workspace = true\n[features]\nhost = [\"autoxide-kernel/host\"]\n";
        assert_eq!(enables_host(manifest), [1, 3]);
    }
}
