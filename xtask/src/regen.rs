//! `cargo xtask regen [--check]`: sinh lại MỘT lần mọi file tự động của repo, theo đúng thứ tự phụ thuộc, thay cho
//! chuỗi lệnh chạy tay:
//!
//! - `docs/openapi.json` ← `autoxide openapi`
//! - `docs/mcp-tools.json` ← `autoxide mcp-manifest`
//! - `docs/events.json` ← `autoxide events-manifest`
//! - `docs/schema.graphql` ← `autoxide graphql-schema`
//! - `docs/cli.json` ← `autoxide cli-manifest`
//! - `.env.example` ← `autoxide config --env-example`
//! - `docs/config.json` ← `autoxide config --json`
//! - `docs/error-codes.md` ← mã nguồn (`error_catalog.rs`, không cần binary)
//! - `crates/cli/src/template.bundle` ← `examples/external-module` + `Cargo.lock` + tên `modules/*` (khuôn nhúng của
//!   `cargo autoxide new`, không cần binary; `cargo xtask check` cũng so nó)
//! - `sdk/typescript/src/schema.ts`, `sdk/python/src/autoxide_sdk/{schema,operations}.py` ← `cargo xtask sdk` (đọc
//!   `docs/openapi.json` vừa sinh, nên đứng sau nó)
//!
//! `--check`: chỉ so bảy file đầu và in ĐÚNG lệnh phải chạy khi lệch, không ghi gì. SDK đã có `cargo xtask sdk
//! --check` riêng, rẻ hơn.
//!
//! Hai bản binary:
//! - Mặc định (`regen`, `regen --check`): `cargo build -p autoxide --bin autoxide` — đúng bộ feature của bản phát hành
//!   (kernel không bật `testing`). File trong repo luôn sinh từ bản này.
//! - `regen --check --test-build` (chỉ `./gate.sh` dùng, ngay trước bước test): binary `autoxide` mà `cargo test
//!   --no-run --workspace` dựng cho test tích hợp — ĐÚNG lệnh build của bước test (`test-affected` qua nextest,
//!   `test-all`), nên bước test dùng lại artifact, không biên dịch lại. Đo (máy 4 nhân, sửa một dòng kernel): dựng
//!   riêng bản phát hành tốn ~230 s vì bộ feature khác bản test làm gần như cả cây biên dịch lại. Gõ tay (GATE_LOCAL
//!   =off, không có bước test) thì dùng mặc định: build bộ test cả workspace chỉ để lấy một binary là phí.
//!   Bản test bật thêm feature của dev-dependency (`testing` của kernel…). Feature đó THÊM route / setting / tool vào
//!   output thì `--check` đỏ (so với file sinh từ bản phát hành). Ngược lại — thứ chỉ bản phát hành có
//!   (`cfg(not(feature = "testing"))` sinh ra output) — thì `--check --test-build` không thấy, cũng như các bài test so
//!   file sinh (`crates/app/src/commands/*.rs`) vốn chạy với bộ feature này. Hiện không có chỗ nào như vậy: so trực
//!   tiếp bảy output của hai bản, giống từng byte (14/12/2026). `regen --check` gõ tay vẫn so bằng bản phát hành.
//!
//! Binary chạy CÔ LẬP: thư mục tạm rỗng làm thư mục hiện tại và môi trường trống. Lý do: `autoxide` đọc `.env` ở thư
//! mục hiện tại và `DATABASE_URL`, và các lệnh này vẫn mở (tạo) database đó — đo: `.env` có `DATABASE_URL` làm lệnh tạo
//! file database ở đường dẫn ấy. Chạy ở gốc repo thì `.env` và `DATABASE_URL` của người phát triển (có thể trỏ vào một
//! database thật) lọt vào; nay chúng không với tới được.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

/// (file, tham số của `autoxide`).
const OUTPUTS: &[(&str, &[&str])] = &[
    ("docs/openapi.json", &["openapi"]),
    ("docs/mcp-tools.json", &["mcp-manifest"]),
    ("docs/events.json", &["events-manifest"]),
    ("docs/schema.graphql", &["graphql-schema"]),
    ("docs/cli.json", &["cli-manifest"]),
    (".env.example", &["config", "--env-example"]),
    ("docs/config.json", &["config", "--json"]),
];

/// Lệnh người dùng chạy khi `--check` báo lệch.
pub const FIX_COMMAND: &str = "cargo xtask regen";

/// Dòng báo một file lệch (`--check`), có lệnh sửa.
pub fn stale_message(file: &str) -> String {
    format!("[generated-file] {file}: out of date — run `{FIX_COMMAND}` and commit the result")
}

/// Sinh (hay so) bảy file từ binary `autoxide`. Trả danh sách file lệch (rỗng: khớp hết); không `check` thì đã ghi.
/// `test_build`: lấy binary từ bản build test (xem đầu file); chỉ dùng khi `check`.
pub fn outputs(root: &Path, check: bool, test_build: bool) -> Result<Vec<&'static str>, String> {
    let binary = if check && test_build { test_build_binary(root)? } else { build_binary(root)? };
    let sandbox = Sandbox::new()?;
    let mut generated = Vec::new();
    for (file, args) in OUTPUTS {
        generated.push((*file, run(&binary, sandbox.path(), args)?));
    }
    apply(root, &generated, check)
}

/// Phần thuần: so từng file với nội dung sinh; không `check` thì ghi các file lệch. Trả danh sách file lệch.
fn apply(
    root: &Path,
    generated: &[(&'static str, String)],
    check: bool,
) -> Result<Vec<&'static str>, String> {
    let mut stale = Vec::new();
    for (file, content) in generated {
        let current = fs::read_to_string(root.join(file)).unwrap_or_default();
        if current != *content {
            stale.push(*file);
            if !check {
                fs::write(root.join(file), content).map_err(|error| format!("{file}: {error}"))?;
            }
        }
    }
    Ok(stale)
}

/// Khuôn nhúng của `cargo autoxide new`, sinh từ ví dụ trong repo.
pub const TEMPLATE_BUNDLE: &str = "crates/cli/src/template.bundle";

/// Sinh (hay so, khi `check`) [`TEMPLATE_BUNDLE`]. Trả `true` khi file lệch (không `check` thì đã ghi lại).
pub fn template_bundle(root: &Path, check: bool) -> Result<bool, String> {
    let template = autoxide_cli::template::Template::from_dirs(
        &root.join("examples/external-module"),
        &root.join("modules"),
        &root.join("Cargo.lock"),
    )?;
    let stale = apply(root, &[(TEMPLATE_BUNDLE, template.to_bundle())], check)?;
    Ok(!stale.is_empty())
}

#[derive(Deserialize)]
struct Message {
    reason: String,
    executable: Option<PathBuf>,
    target: Option<Target>,
    profile: Option<Profile>,
}

#[derive(Deserialize)]
struct Profile {
    test: bool,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
}

/// Dựng binary `autoxide` với bộ feature của bản phát hành (cargo chạy ở gốc repo để theo `rust-toolchain.toml`) và
/// trả đường dẫn của nó.
fn build_binary(root: &Path) -> Result<PathBuf, String> {
    cargo_binary(root, &["build", "--locked", "-p", "autoxide", "--bin", "autoxide"])
}

/// Binary `autoxide` của bản build test cả workspace: đúng tham số `build_tests` (`affected.rs`) và nextest
/// (`cargo nextest run --workspace --locked` gọi `cargo test --no-run` với chúng) dùng, để bước test dùng lại.
fn test_build_binary(root: &Path) -> Result<PathBuf, String> {
    cargo_binary(root, &["test", "--workspace", "--locked", "--no-run"])
}

/// Chạy `cargo <args>` và trả đường dẫn binary `autoxide` thường (không phải chương trình unit test của nó) mà cargo
/// báo đã dựng.
fn cargo_binary(root: &Path, args: &[&str]) -> Result<PathBuf, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    // Bỏ biến `cargo run` đặt cho xtask, như `build_tests`: cùng môi trường thì cùng artifact.
    let output = crate::affected::without_cargo_run_env(&mut Command::new(&cargo))
        .args(args)
        .arg("--message-format=json-render-diagnostics")
        .current_dir(root)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cannot run `{cargo} {}`: {error}", args[0]))?;
    if !output.status.success() {
        return Err("building `autoxide` failed (see the errors above)".to_owned());
    }
    autoxide_binary(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| "cargo did not report the `autoxide` binary".to_owned())
}

/// Đường dẫn binary `autoxide` (target `bin`, không phải bản unit test `profile.test`) trong JSON của cargo.
fn autoxide_binary(stdout: &str) -> Option<PathBuf> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Message>(line).ok())
        .filter(|message| message.reason == "compiler-artifact")
        .filter(|message| !message.profile.as_ref().is_some_and(|profile| profile.test))
        .filter(|message| {
            message.target.as_ref().is_some_and(|target| {
                target.name == "autoxide" && target.kind.contains(&"bin".to_owned())
            })
        })
        .find_map(|message| message.executable)
}

/// Thư mục tạm rỗng, xoá khi hết dùng.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("autoxide-regen-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Sandbox(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Lệnh chạy binary cô lập: thư mục hiện tại là `dir` (rỗng, không có `.env`), môi trường trống.
fn isolated(binary: &Path, dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(binary);
    command.args(args).current_dir(dir).env_clear().stdin(Stdio::null());
    command
}

fn run(binary: &Path, dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = isolated(binary, dir, args)
        .output()
        .map_err(|error| format!("cannot run {}: {error}", binary.display()))?;
    if !output.status.success() {
        // Cảnh báo lúc khởi động (thiếu khoá…) chỉ nhiễu khi thành công; lỗi thì in hết.
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        return Err(format!("`autoxide {}` failed (see above)", args.join(" ")));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| format!("autoxide output is not UTF-8: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("xtask-regen-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("docs")).unwrap();
        path
    }

    fn sample() -> Vec<(&'static str, String)> {
        vec![("docs/openapi.json", "new".to_owned()), ("docs/mcp-tools.json", "same".to_owned())]
    }

    #[test]
    fn check_bao_lech_va_khong_ghi_gi() {
        let root = temp("check");
        fs::write(root.join("docs/openapi.json"), "old").unwrap();
        fs::write(root.join("docs/mcp-tools.json"), "same").unwrap();

        let stale = apply(&root, &sample(), true).unwrap();

        assert_eq!(stale, ["docs/openapi.json"]);
        assert_eq!(
            fs::read_to_string(root.join("docs/openapi.json")).unwrap(),
            "old",
            "--check không ghi"
        );
        let message = stale_message(stale[0]);
        assert!(
            message.contains("docs/openapi.json") && message.contains("`cargo xtask regen`"),
            "{message}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn khong_check_thi_ghi_file_lech_va_bo_qua_file_khop() {
        let root = temp("write");
        fs::write(root.join("docs/mcp-tools.json"), "same").unwrap();

        let stale = apply(&root, &sample(), false).unwrap();

        assert_eq!(stale, ["docs/openapi.json"], "file thiếu coi như lệch");
        assert_eq!(fs::read_to_string(root.join("docs/openapi.json")).unwrap(), "new");
        assert!(apply(&root, &sample(), true).unwrap().is_empty(), "ghi xong thì khớp");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lay_binary_thuong_khong_lay_ban_unit_test() {
        let line = |name: &str, kind: &str, test: bool, exe: &str| {
            serde_json::json!({
                "reason": "compiler-artifact",
                "target": {"name": name, "kind": [kind]},
                "profile": {"test": test},
                "executable": exe,
            })
            .to_string()
        };
        let stdout = [
            r#"{"reason":"build-script-executed"}"#.to_owned(),
            line("autoxide", "bin", true, "/t/deps/autoxide-abc"),
            line("autoxide", "test", true, "/t/deps/integration-abc"),
            line("autoxide-kernel", "lib", false, "/t/x"),
            line("autoxide", "bin", false, "/t/debug/autoxide"),
        ]
        .join("\n");
        assert_eq!(autoxide_binary(&stdout), Some(PathBuf::from("/t/debug/autoxide")));
        assert_eq!(autoxide_binary(&line("autoxide", "bin", true, "/t/deps/autoxide-abc")), None);
    }

    #[test]
    fn binary_chay_trong_thu_muc_tam_rong_khong_co_env() {
        let sandbox = Sandbox::new().unwrap();
        assert!(fs::read_dir(sandbox.path()).unwrap().next().is_none(), "thư mục tạm rỗng");
        assert!(!sandbox.path().join(".env").exists());
        let command = isolated(Path::new("autoxide"), sandbox.path(), &["openapi"]);
        assert_eq!(command.get_current_dir(), Some(sandbox.path()));
        assert_ne!(
            Some(sandbox.path()),
            std::env::current_dir().ok().as_deref(),
            "không chạy ở thư mục hiện tại"
        );
    }
}
