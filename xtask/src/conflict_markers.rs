//! Luật `conflict-markers`: không còn dấu xung đột merge sót trong file văn bản git theo dõi.
//!
//! Một lần `git merge` có xung đột để lại dòng bắt đầu bằng `<<<<<<< ` hay `>>>>>>> `. Hai dòng đó không bao giờ là
//! nội dung hợp lệ, nên luật báo đúng từng dòng kèm `file:dòng`. Dòng `=======` đứng một mình KHÔNG bị báo: đó là đường
//! kẻ hợp lệ trong Markdown và RST; hai dấu mở và đóng đã đủ để bắt xung đột.
//!
//! Chỉ quét file đuôi trong [`TEXT_EXTENSIONS`] mà git theo dõi (file nhị phân không đọc). Không gọi mạng. Luật chạy
//! trong `cargo xtask check`, nên gate nhanh và CI đều bắt.

use std::fs;
use std::path::Path;

use crate::boundaries::Violation;

const RULE: &str = "conflict-markers";

/// Đuôi file văn bản được quét: nơi xung đột merge hay để lại dấu.
const TEXT_EXTENSIONS: &[&str] = &["md", "rs", "toml", "json", "yml", "yaml", "sh", "lock", "txt"];

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for file in crate::rust_free::tracked_files(root)?.iter().filter(|file| is_text_file(file)) {
        // File theo dõi đã xoá khỏi đĩa (chưa commit) hoặc không đọc được dạng UTF-8 thì bỏ: git sẽ báo.
        let Ok(text) = fs::read_to_string(root.join(file)) else {
            continue;
        };
        violations.extend(check_text(file, &text));
    }
    Ok(violations)
}

/// File có đuôi văn bản cần quét.
fn is_text_file(file: &str) -> bool {
    file.rsplit_once('.').is_some_and(|(_, extension)| TEXT_EXTENSIONS.contains(&extension))
}

/// Mọi dòng dấu xung đột trong `text`, mỗi dòng một lỗi.
fn check_text(file: &str, text: &str) -> Vec<Violation> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| is_marker(line))
        .map(|(index, _)| Violation {
            rule: RULE,
            location: format!("{file}:{}", index + 1),
            // Sửa: giữ đúng nội dung muốn có, xoá dòng `<<<<<<<` / `=======` / `>>>>>>>` và đoạn của bên bỏ,
            // rồi commit. Không sửa bằng cách tắt luật.
            message: "merge conflict marker left in the file: keep the wanted text, delete the \
                      `<<<<<<<`, `=======` and `>>>>>>>` lines, then commit"
                .to_owned(),
        })
        .collect()
}

/// Dòng mở hoặc đóng một khối xung đột của git (`<<<<<<< HEAD`, `>>>>>>> origin/develop`).
fn is_marker(line: &str) -> bool {
    line == "<<<<<<<"
        || line.starts_with("<<<<<<< ")
        || line == ">>>>>>>"
        || line.starts_with(">>>>>>> ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bat_dau_va_ket_thuc_xung_dot() {
        let text = "# Tiêu đề\n\n<<<<<<< HEAD\nA\n=======\nB\n>>>>>>> origin/develop\n";
        let found: Vec<String> =
            check_text("README.md", text).into_iter().map(|v| v.location).collect();
        assert_eq!(found, ["README.md:3", "README.md:7"]);
    }

    #[test]
    fn file_sach_xanh() {
        // `=======` đứng một mình là đường kẻ Markdown hợp lệ; `<<< ` giữa dòng không phải dấu.
        let text = "# Tiêu đề\n\n-----\n\n=======\n\n```text\n<<< không phải dấu\n```\n";
        assert!(check_text("docs/a.md", text).is_empty());
    }

    #[test]
    fn chon_file_van_ban() {
        assert!(is_text_file("docs/a.md"));
        assert!(is_text_file("crates/x/src/lib.rs"));
        assert!(is_text_file("Cargo.lock"));
        assert!(!is_text_file("assets/logo.png"));
        assert!(!is_text_file("LICENSE"));
    }
}
