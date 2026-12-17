//! Hai lệnh của `cargo xtask stable-signatures`: chạy bước kiểm, và hỏi gate nhanh có cần chạy nó không.

use std::process::ExitCode;

use crate::api_diff::git;
use crate::{affected, baseline, stable_surface, workspace};

/// `stable-signatures --needed-since <base>`: in `true` / `false` — gate nhanh có cần chạy `stable-signatures` cho
/// thay đổi kể từ chỗ rẽ nhánh với `base` (cộng thay đổi chưa commit) không; lý do ra stderr.
pub fn needed_since(base: &str) -> ExitCode {
    let result = workspace::load().map_err(|error| error.to_string()).and_then(|workspace| {
        let changed = affected::changed_files(&workspace.root, base)?;
        let merge_base = git(&workspace.root, &["merge-base", "HEAD", base])?;
        let merge_base = merge_base.trim();
        // Bản ở chỗ rẽ nhánh và bản trên đĩa (gồm thay đổi chưa commit, như `changed_files`). File không có ở một
        // trong hai bên (mới, xoá, đổi tên) → `None` → chạy.
        let sources = |file: &str| {
            let old = git(&workspace.root, &["show", &format!("{merge_base}:{file}")]).ok()?;
            let new = std::fs::read_to_string(workspace.root.join(file)).ok()?;
            Some((old, new))
        };
        Ok(super::modules::needed(&workspace, &changed, &sources))
    });
    match result {
        Ok((needed, reason)) => {
            eprintln!("stable-signatures: {reason}");
            println!("{needed}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            // Không biết chắc thì chạy.
            eprintln!("stable-signatures: {error}; running it");
            println!("true");
            ExitCode::SUCCESS
        }
    }
}

/// `stable-signatures`: chữ ký và phạm vi của phần ổn định — rustdoc JSON của kernel, testkit và `autoxide` với feature
/// mặc định.
pub fn run() -> ExitCode {
    let result = workspace::load().map_err(|error| error.to_string()).and_then(|workspace| {
        let found = super::run(&workspace)?;
        // Chỉ chữ ký (kiểu thư viện / thử nghiệm) có chỗ cũ; phạm vi (mục `pub` ngoài danh sách) không có: mọi mục
        // `pub` của bản dựng mặc định đã được xếp hạng, mục mới thì xếp ngay.
        let (surface, signatures): (Vec<_>, Vec<_>) =
            found.into_iter().partition(|violation| violation.rule == "stable-surface");
        let mut filtered = baseline::apply_file(&workspace.root, super::BASELINE, signatures)?;
        filtered.violations.extend(surface);
        Ok(filtered)
    });
    match result {
        Ok(filtered) => {
            for warning in &filtered.warnings {
                eprintln!("{warning}");
            }
            if filtered.violations.is_empty() {
                println!(
                    "xtask stable-signatures: the stable Rust surface ({}) has no wrapped library or unstable type in its signatures, \
                     and no public item outside it",
                    stable_surface::LIST
                );
                return ExitCode::SUCCESS;
            }
            for violation in &filtered.violations {
                eprintln!("{violation}");
            }
            eprintln!("xtask stable-signatures: {} violation(s)", filtered.violations.len());
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("xtask stable-signatures: {error}");
            ExitCode::FAILURE
        }
    }
}
