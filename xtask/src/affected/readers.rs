//! File Rust đọc file NGOÀI thư mục crate của nó lúc chạy (test so bản sinh với bản đã commit, chạy ví dụ của hướng
//! dẫn…). Đổi file được đọc thì phải chạy test của crate chứa chỗ đọc — `cargo xtask test-affected` / `test-filter`
//! dựa vào bảng này — và file đó không bao giờ được coi là "chỉ tài liệu" (`scripts/rust-free-paths.txt`).
//!
//! Vì sao là bảng đóng có luật kiểm, không phải danh sách nhớ tay: trước đây hai danh sách viết tay trong
//! `affected.rs` sót vài chỗ đọc (vd `docs/quality/`, `xtask/migration-schema/`). Giờ [`detect`] dò mọi dòng Rust tạo
//! đường dẫn thoát khỏi crate lúc chạy — `CARGO_MANIFEST_DIR` nối `..`, `.join("..…")`, `concat!(…, "/..…")`, hay
//! `read_to_string("../…")` tương đối với thư mục crate (thư mục làm việc của test) — và `cargo xtask check` đỏ khi
//! một file có chỗ đọc như vậy mà chưa có trong [`READERS`], hay [`READERS`] còn dòng không còn chỗ đọc. File nhúng lúc
//! biên dịch (`include_str!` / `include_bytes!`) không cần ghi ở đây: `affected::included_files` tự dò.

use std::path::Path;

use crate::boundaries::Violation;

/// Một file Rust có chỗ đọc ngoài crate.
pub struct Reader {
    /// File Rust (tính từ gốc repo).
    pub source: &'static str,
    /// Đường dẫn được đọc, tính từ gốc repo; kết thúc bằng `/` là cả thư mục.
    pub reads: &'static [&'static str],
    /// Chỗ đọc là test chạy lại một luật của `cargo xtask check` trên chính repo (đọc gần như mọi file). Mọi gate —
    /// kể cả gate nhanh chỉ-tài-liệu và pull request CI bỏ phần Rust — đều chạy `cargo xtask check`, nên file luật đó
    /// đọc không cần kéo test này; ghi rõ để người đọc bảng biết vì sao `reads` không liệt kê hết.
    pub reruns_check: bool,
}

const fn reads(source: &'static str, reads: &'static [&'static str]) -> Reader {
    Reader { source, reads, reruns_check: false }
}

const fn reruns_check(source: &'static str, reads: &'static [&'static str]) -> Reader {
    Reader { source, reads, reruns_check: true }
}

pub const READERS: &[Reader] = &[
    // Việc mẫu của agent đối chiếu với hợp đồng và schema của chính nó.
    reads(
        "crates/app/src/e2e/agent_eval/mod.rs",
        &["docs/mcp-tools.json", "docs/openapi.json", "docs/quality/"],
    ),
    // Lược đồ đã ghi của migration so với lược đồ dựng thật.
    reads("crates/app/src/e2e/migration_schema.rs", &["xtask/migration-schema/"]),
    // `e2e::guides`: chạy mọi ví dụ của hướng dẫn, so khối code bản tiếng Việt với bản tiếng Anh.
    reads("crates/app/src/e2e/guides.rs", &["docs/guides/"]),
    reads("crates/app/src/e2e/guides_endpoints.rs", &["docs/guides/", "docs/openapi.json"]),
    // Bản sinh từ code phải khớp bản đã commit.
    reads("crates/app/tests/integration/cli.rs", &[".env.example", "docs/openapi.json"]),
    // Trường tên kiểu bí mật của thân request phải `writeOnly`; che theo schema thật của từng module.
    reads("crates/kernel/src/ops/approvals/secret_fields.rs", &["docs/openapi.json"]),
    // Khuôn nhúng của `cargo autoxide new` khớp ví dụ module ngoài và module chính thức.
    reads("crates/cli/src/template.rs", &["examples/external-module/", "modules/"]),
    // Mọi luật của xtask có cách sửa.
    reads("crates/cli/src/hints.rs", &["xtask/src/"]),
    // So hợp đồng đã commit với chính nó / với bản sửa.
    reads("xtask/src/api_diff/tests.rs", &["docs/openapi.json", "docs/mcp-tools.json"]),
    reads("xtask/src/api_diff/events.rs", &["docs/events.json"]),
    reads("xtask/src/api_diff/webhooks.rs", &["docs/openapi.json"]),
    // Sinh khung module từ khuôn thật (`modules/notes`, `examples/external-module/hello`).
    reads("xtask/src/scaffold.rs", &["modules/notes/", "examples/"]),
    // Workflow đăng image và workflow gate dùng chung.
    reads("xtask/src/upgrade.rs", &[".github/workflows/"]),
    // Test so bản bash với bản Rust của danh sách, rồi chạy luật `rust-free-paths` trên repo.
    reruns_check(
        "xtask/src/rust_free.rs",
        &["scripts/rust-changed.sh", "scripts/rust-free-paths.txt"],
    ),
    // Chạy luật tài liệu (cặp tiếng Anh / tiếng Việt, liên kết…) trên repo.
    reruns_check("xtask/src/docs.rs", &[]),
    // Chạy luật danh mục event trên repo.
    reruns_check("xtask/src/event_payload.rs", &["docs/events.json"]),
];

/// File Rust của chính bảng này và của các test về nó: chứa mẫu chỗ đọc làm dữ liệu, không đọc gì.
const SELF: &[&str] = &["xtask/src/affected/readers.rs", "xtask/src/affected/tests.rs"];

/// Dòng có tạo đường dẫn thoát khỏi thư mục crate lúc chạy không.
pub fn escapes(line: &str) -> bool {
    let code = line.trim_start();
    if code.starts_with("//") {
        return false;
    }
    code.contains(".join(\"..")
        || code.contains("\"/..")
        || (code.contains("CARGO_MANIFEST_DIR") && code.contains(".parent()"))
        || ["read_to_string", "read_dir", "fs::read", "File::open", "Path::new", "PathBuf::from"]
            .iter()
            .any(|call| code.contains(&format!("{call}(\"../")))
}

/// Mọi file Rust (đã theo dõi hay mới, trừ file bị gitignore) có chỗ đọc ngoài crate: (file, số dòng đầu tiên).
pub fn detect(root: &Path) -> Result<Vec<(String, usize)>, String> {
    let mut found = Vec::new();
    for file in crate::lengths::rust_files(root)? {
        if SELF.contains(&file.as_str()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(&file)) else { continue };
        if let Some(line) = text.lines().position(escapes) {
            found.push((file, line + 1));
        }
    }
    Ok(found)
}

/// Bảng [`READERS`] khớp đúng các chỗ [`detect`] thấy.
pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let found = detect(root)?;
    let mut violations = Vec::new();
    for (file, line) in &found {
        if !READERS.iter().any(|reader| reader.source == file) {
            violations.push(Violation {
                rule: "rust-readers",
                location: format!("{file}:{line}"),
                message: "builds a path outside its crate at run time; add the file to READERS in \
                          xtask/src/affected/readers.rs with the paths it reads, so a change to them runs its \
                          tests and they are never treated as documentation only"
                    .to_owned(),
            });
        }
    }
    for reader in READERS {
        if reader.reads.is_empty() && !reader.reruns_check {
            violations.push(Violation {
                rule: "rust-readers",
                location: reader.source.to_owned(),
                message:
                    "lists no path it reads in READERS (xtask/src/affected/readers.rs); name them"
                        .to_owned(),
            });
        }
        if !found.iter().any(|(file, _)| file == reader.source) {
            violations.push(Violation {
                rule: "rust-readers",
                location: reader.source.to_owned(),
                message: "is listed in READERS (xtask/src/affected/readers.rs) but no longer reads outside its \
                          crate at run time; remove the entry"
                    .to_owned(),
            });
        }
    }
    Ok(violations)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nhan_ra_moi_cach_thoat_khoi_crate() {
        for line in [
            r#"Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)"#,
            r#"    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guides")"#,
            r#"std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/openapi.json"))"#,
            r#"let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();"#,
            r#"std::fs::read_to_string("../../README.md")"#,
            r#"for entry in std::fs::read_dir("../docs")"#,
            r#"[here.join("src"), here.join("../../xtask/src")]"#,
        ] {
            assert!(escapes(line), "{line}");
        }
    }

    #[test]
    fn khong_nham_du_lieu_va_file_nhung() {
        for line in [
            r#"const V: &str = include_str!("../locales/vi.json");"#,
            r#"for bad in ["../x", "notes/../../x", "/etc/passwd"] {"#,
            r#"Path::new(env!("CARGO_MANIFEST_DIR")).join("locales")"#,
            r#"// Path::new(env!("CARGO_MANIFEST_DIR")).join("..")"#,
            r#"concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")"#,
        ] {
            assert!(!escapes(line), "{line}");
        }
    }

    /// Bảng khớp repo thật: không chỗ đọc nào thiếu, không dòng nào thừa.
    #[test]
    fn bang_khop_repo_that() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let violations = check(&root).unwrap();
        assert!(violations.is_empty(), "{violations:#?}");
    }
}
