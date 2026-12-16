//! Luật `file-length`: file `.rs` quá [`MAX_LINES`] dòng thì chặn — file ngắn thì agent đọc trọn một lần, sửa không
//! giẫm nhau. Quá [`WARN_LINES`] dòng chỉ là cảnh báo nên `cargo xtask check` in ra, còn lệnh này (module ngoài repo)
//! không in.
//!
//! Hai nơi dùng chung hằng số và câu báo: `cargo xtask check` (`xtask/src/lengths.rs`, có danh sách file cũ chờ tách
//! `xtask/file-length-baseline.txt`) và `cargo autoxide check` (module ngoài repo chưa từng có file dài từ trước nên
//! không có danh sách miễn: file nào quá giới hạn là vi phạm).

use crate::boundaries::{Violation, rust_files};
use crate::workspace::Workspace;

/// Quá số dòng này: cảnh báo.
pub const WARN_LINES: usize = 800;
/// Quá số dòng này: chặn.
pub const MAX_LINES: usize = 1200;

/// Câu báo cho file `lines` dòng quá [`MAX_LINES`] (không kèm chuyện danh sách miễn của repo core).
pub fn over_limit(lines: usize) -> String {
    format!(
        "{lines} lines, over the limit of {MAX_LINES} — split it into submodules by responsibility (move code, do \
         not change it)"
    )
}

/// Cho module ngoài repo (`cargo autoxide check`): file `.rs` dưới `src/`, `tests/`, `benches/` của các crate trong
/// `workspace` mà dài quá [`MAX_LINES`].
pub fn check_workspace(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for package in &workspace.packages {
        let crate_dir = workspace.root.join(&package.dir);
        for folder in ["src", "tests", "benches"] {
            if !crate_dir.join(folder).is_dir() {
                continue;
            }
            // `rust_files` luôn ghi tiền tố `src/`: đổi thành thư mục đang quét.
            for file in rust_files(&crate_dir.join(folder))? {
                let file = format!("{folder}{}", file.strip_prefix("src").unwrap_or(&file));
                let text = std::fs::read_to_string(crate_dir.join(&file))
                    .map_err(|error| format!("{}/{file}: {error}", package.dir))?;
                let lines = text.lines().count();
                if lines > MAX_LINES {
                    violations.push(Violation {
                        rule: "file-length",
                        location: format!("{}/{file}", package.dir),
                        message: over_limit(lines),
                    });
                }
            }
        }
    }
    Ok(violations)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cau_bao_neu_so_dong_va_gioi_han() {
        let message = over_limit(1300);
        assert!(message.starts_with("1300 lines"), "{message}");
        assert!(message.contains("1200"), "{message}");
    }
}
