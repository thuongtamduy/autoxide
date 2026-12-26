//! Luật `mcp-parity` cho module ở repo riêng: so REST ↔ MCP trên tài liệu của chính máy chủ trong repo đó, bằng cùng phần
//! kiểm với `cargo xtask check` ([`mcp_parity`]).
//!
//! Đọc tài liệu từ máy chủ thật, không đọc mã nguồn: permission của tool, đường dẫn route, header và schema đầu vào chỉ
//! đủ khi chương trình đã dựng xong. Máy chủ là crate có binary và phụ thuộc crate `autoxide`, ở cùng workspace với module
//! (`server/` của khuôn `cargo autoxide new`); lệnh dựng nó đúng như `cargo build` của `check.sh`, nên bước dựng sau đó của
//! `check.sh` dùng lại.
//!
//! Ngoại lệ và cặp tên khác nhau khai trong thư mục crate module: [`ALLOW_FILE`], [`PAIRS_FILE`] (cùng cú pháp với repo
//! core).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde_json::Value;

use crate::boundaries::Violation;
use crate::mcp_parity::{self, Names, Report};

pub const ALLOW_FILE: &str = "mcp-parity-allow.txt";
pub const PAIRS_FILE: &str = "mcp-parity-pairs.txt";
const RULE: &str = "mcp-parity";

/// Tài liệu của máy chủ trong repo.
#[derive(Debug)]
pub struct Documents {
    /// Tên binary, để câu báo nêu được lệnh in ra tài liệu.
    pub server: String,
    pub openapi: Value,
    pub tools: Value,
}

/// Dựng máy chủ của workspace chứa crate ở `dir` và lấy tài liệu của nó. `Ok(None)`: workspace không có máy chủ nào.
/// `Err`: không dựng hay không chạy được; tài liệu thiếu thì không kiểm được gì nên bên gọi phải báo đỏ.
pub fn load(dir: &Path) -> Result<Option<Documents>, String> {
    let dir =
        dir.canonicalize().map_err(|error| format!("cannot open {}: {error}", dir.display()))?;
    let metadata = metadata(&dir)?;
    let Some((package, server)) = metadata.server()? else { return Ok(None) };
    let binary = build(&metadata.workspace_root, &package, &server)?;
    let sandbox = Sandbox::new()?;
    let read = |command: &str| -> Result<Value, String> {
        let text = run(&binary, &server, &sandbox.0, command)?;
        serde_json::from_str(&text)
            .map_err(|error| format!("`{server} {command}` did not print JSON: {error}"))
    };
    let (openapi, tools) = (read("openapi")?, read("mcp-manifest")?);
    Ok(Some(Documents { server, openapi, tools }))
}

/// Kiểm phần của module `module` (crate ở `dir`) trong `documents`. `None`: máy chủ không có operation hay tool nào của
/// module (chưa đăng ký ở `main.rs`, hay module không có API).
pub fn check(dir: &Path, module: &str, documents: &Documents) -> Result<Option<Report>, String> {
    let (openapi, tools) =
        (operations_of(&documents.openapi, module), tools_of(&documents.tools, module));
    if openapi["paths"].as_object().is_none_or(serde_json::Map::is_empty)
        && tools["tools"].as_array().is_none_or(Vec::is_empty)
    {
        return Ok(None);
    }
    let read = |file: &str| match std::fs::read_to_string(dir.join(file)) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("cannot read {}: {error}", dir.join(file).display())),
    };
    let names = Names {
        openapi: &format!("`{} openapi`", documents.server),
        tools: &format!("`{} mcp-manifest`", documents.server),
        allow: ALLOW_FILE,
        pairs: PAIRS_FILE,
    };
    let (allow, pairs) = (read(ALLOW_FILE)?, read(PAIRS_FILE)?);
    mcp_parity::check_documents(&openapi, &tools, &allow, &pairs, &names).map(Some)
}

/// Máy chủ không cho được tài liệu: một vi phạm, không phải bỏ qua.
pub fn unavailable(error: String) -> Violation {
    Violation { rule: RULE, location: "Cargo.toml".to_owned(), message: error }
}

/// Chỉ giữ operation của module: kernel gắn mọi route của module dưới `/api/v1/<module>`.
fn operations_of(openapi: &Value, module: &str) -> Value {
    let base = format!("/api/v1/{module}");
    let paths: serde_json::Map<String, Value> = openapi
        .get("paths")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(path, _)| {
            path.strip_prefix(&base).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        .map(|(path, item)| (path.clone(), item.clone()))
        .collect();
    serde_json::json!({ "paths": paths })
}

/// Chỉ giữ tool của module: kernel đặt tên `<module>.<tên>`.
fn tools_of(manifest: &Value, module: &str) -> Value {
    let tools: Vec<&Value> = manifest
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .and_then(|name| name.split_once('.'))
                .is_some_and(|(owner, _)| owner == module)
        })
        .collect();
    serde_json::json!({ "tools": tools })
}

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    default_run: Option<String>,
    dependencies: Vec<Dependency>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    /// `null`: phụ thuộc thường.
    kind: Option<String>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
}

impl Metadata {
    /// `(package, binary)` của máy chủ. Nhiều hơn một thì không đoán: lỗi nêu cách chọn.
    fn server(&self) -> Result<Option<(String, String)>, String> {
        let mut servers = Vec::new();
        for package in &self.packages {
            let is_server = package
                .dependencies
                .iter()
                .any(|dependency| dependency.name == "autoxide" && dependency.kind.is_none());
            let binaries: Vec<&str> = package
                .targets
                .iter()
                .filter(|target| target.kind.iter().any(|kind| kind == "bin"))
                .map(|target| target.name.as_str())
                .collect();
            if !is_server || binaries.is_empty() {
                continue;
            }
            let chosen = match (&package.default_run, binaries.as_slice()) {
                (Some(name), _) => name.as_str(),
                (None, [only]) => only,
                (None, _) => {
                    return Err(format!(
                        "the package `{}` has several binaries ({}); set `default-run` in its Cargo.toml to the server, \
                         so that its REST operations and MCP tools can be compared",
                        package.name,
                        binaries.join(", ")
                    ));
                }
            };
            servers.push((package.name.clone(), chosen.to_owned()));
        }
        if servers.len() > 1 {
            let names: Vec<&str> = servers.iter().map(|(package, _)| package.as_str()).collect();
            return Err(format!(
                "several packages of the workspace are Autoxide servers ({}): keep one, so that its REST operations and \
                 MCP tools can be compared",
                names.join(", ")
            ));
        }
        Ok(servers.pop())
    }
}

fn metadata(dir: &Path) -> Result<Metadata, String> {
    let output = crate::workspace::cargo_plain()
        .args(["metadata", "--format-version", "1", "--no-deps", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .output()
        .map_err(|error| format!("cannot run `cargo metadata`: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "`cargo metadata` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("cannot parse `cargo metadata` output: {error}"))
}

/// Dòng JSON của cargo báo một thứ vừa dựng (hay dùng lại).
#[derive(Deserialize)]
struct Built {
    reason: String,
    target: Option<Target>,
    executable: Option<PathBuf>,
}

/// Dựng binary `server`, trả đường dẫn cargo báo (đúng cả khi người dùng đổi thư mục build).
fn build(root: &Path, package: &str, server: &str) -> Result<PathBuf, String> {
    let mut command = crate::workspace::cargo_plain();
    // Chạy ở gốc workspace: `.cargo/config.toml` của nó (cờ SQLite…) áp vào lần dựng, như `check.sh`.
    command
        .current_dir(root)
        .args(["build", "--quiet", "-p", package, "--bin", server])
        .arg("--message-format=json-render-diagnostics")
        .stdin(Stdio::null());
    if root.join("Cargo.lock").is_file() {
        command.arg("--locked");
    }
    let output = command.output().map_err(|error| format!("cannot run `cargo build`: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let errors: Vec<&str> =
            stderr.lines().filter(|line| line.contains("error")).take(10).collect();
        return Err(format!(
            "cannot compare REST with MCP: the server does not build (`cargo build -p {package}`): {}",
            if errors.is_empty() { stderr.trim().to_owned() } else { errors.join("; ") }
        ));
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Built>(line).ok())
        .filter(|built| built.reason == "compiler-artifact")
        .filter(|built| {
            built.target.as_ref().is_some_and(|target| {
                target.name == server && target.kind.iter().any(|kind| kind == "bin")
            })
        })
        .find_map(|built| built.executable)
        .ok_or_else(|| format!("cargo did not report the binary `{server}`"))
}

/// Chạy `<server> <lệnh>` cô lập: thư mục hiện tại trống, môi trường trống. Lệnh in tài liệu vẫn mở database ở
/// `DATABASE_URL`, nên `.env` hay biến môi trường của người phát triển không được lọt vào.
fn run(binary: &Path, server: &str, dir: &Path, argument: &str) -> Result<String, String> {
    let output = Command::new(binary)
        .arg(argument)
        .current_dir(dir)
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run {}: {error}", binary.display()))?;
    if !output.status.success() {
        return Err(format!(
            "cannot compare REST with MCP: `{server} {argument}` failed. It runs with no settings: a required one needs \
             no default, only an example of the right form (`Setting::with_example`; a secret needs none): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| format!("`{server} {argument}` output is not UTF-8: {error}"))
}

/// Thư mục tạm trống, xoá khi hết dùng.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Result<Self, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let path = std::env::temp_dir()
            .join(format!("autoxide-check-server-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path)
            .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
        Ok(Sandbox(path))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#""get": {"operationId": "bookmarks_list_bookmarks", "x-permissions": ["bookmarks.read"]}"#;
    const DELETE: &str = r#""delete": {"operationId": "bookmarks_delete_bookmark", "x-permissions": ["bookmarks.write"]}"#;

    // Workspace có đúng dáng `examples/external-module`: module, máy chủ, và crate `autoxide` (ở đây rỗng, để cargo dựng
    // trong vài giây). Máy chủ in tài liệu cho sẵn; nó từ chối chạy khi còn biến môi trường hay file trong thư mục.
    fn workspace(tool: &str) -> Sandbox {
        let root = Sandbox::new().unwrap();
        let openapi = format!(
            r#"{{"paths": {{"/api/v1/bookmarks": {{{LIST}}}, "/api/v1/bookmarks/{{id}}": {{{DELETE}}},
                "/api/v1/bookmarks_old": {{"get": {{"operationId": "bookmarks_old_x"}}}},
                "/api/v1/auth/me": {{"get": {{"operationId": "auth_me"}}}}}}}}"#
        );
        let main = format!(
            "fn main() {{\n    assert!(std::env::vars().next().is_none());\n    \
             assert!(std::fs::read_dir(\".\").unwrap().next().is_none());\n    \
             match std::env::args().nth(1).as_deref() {{\n        \
             Some(\"openapi\") => println!(\"{{}}\", r##\"{openapi}\"##),\n        \
             Some(\"mcp-manifest\") => println!(\"{{}}\", r##\"{{\"tools\": [{tool}]}}\"##),\n        \
             _ => std::process::exit(2),\n    }}\n}}\n"
        );
        let package = |name: &str, more: &str| {
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{more}")
        };
        let files = [
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"bookmarks\", \"server\", \"core\"]\n"
                    .to_owned(),
            ),
            ("core/Cargo.toml", package("autoxide", "")),
            ("core/src/lib.rs", String::new()),
            ("bookmarks/Cargo.toml", package("acme-bookmarks", "")),
            ("bookmarks/src/lib.rs", String::new()),
            (
                "server/Cargo.toml",
                package(
                    "acme-server",
                    "[[bin]]\nname = \"acme\"\npath = \"src/main.rs\"\n[dependencies]\nautoxide = { path = \"../core\" }\n",
                ),
            ),
            ("server/src/main.rs", main),
        ];
        for (path, text) in files {
            let path = root.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    const TOOL_LIST: &str =
        r#"{"name": "bookmarks.list_bookmarks", "permissions": ["bookmarks.read"]}"#;

    #[test]
    fn doc_tai_lieu_cua_may_chu_va_so_rieng_phan_cua_module() {
        let other = r#"{"name": "auth.whoami", "permissions": []}"#;
        let root = workspace(&format!("{TOOL_LIST}, {other}"));
        let module = root.0.join("bookmarks");
        let documents = load(&module).unwrap().unwrap();
        assert_eq!(documents.server, "acme");

        // Operation xoá chưa có tool: đỏ. Operation của module khác (kể cả tên có chung đầu) không bị tính.
        let report = check(&module, "bookmarks", &documents).unwrap().unwrap();
        assert_eq!(report.violations.len(), 1, "{report:?}");
        let found = &report.violations[0];
        assert_eq!(found.location, "`acme openapi` DELETE /api/v1/bookmarks/{id}");
        assert!(found.message.contains("mcp-parity-allow.txt"), "{}", found.message);

        // Khai ngoại lệ trong crate module, có lý do: xanh.
        let allow = "rest-only DELETE /api/v1/bookmarks/{id} # people only\n";
        std::fs::write(module.join(ALLOW_FILE), allow).unwrap();
        let report = check(&module, "bookmarks", &documents).unwrap().unwrap();
        assert!(report.violations.is_empty() && report.warnings.is_empty(), "{report:?}");
        std::fs::remove_file(module.join(ALLOW_FILE)).unwrap();
        // Tool tên khác: khai cặp thì permission của cặp cũng bị so.
        std::fs::write(
            module.join(PAIRS_FILE),
            "bookmarks.list_bookmarks DELETE /api/v1/bookmarks/{id}\n",
        )
        .unwrap();
        let report = check(&module, "bookmarks", &documents).unwrap().unwrap();
        assert_eq!(report.violations.len(), 1, "{report:?}");
        assert!(report.violations[0].message.contains("bookmarks.write"), "{report:?}");

        // Module máy chủ không đăng ký.
        assert!(check(&module, "hello", &documents).unwrap().is_none());
    }

    #[test]
    fn may_chu_hong_thi_la_loi_khong_co_may_chu_thi_none() {
        let root = workspace(TOOL_LIST);
        let module = root.0.join("bookmarks");
        std::fs::write(root.0.join("server/src/main.rs"), "fn main() { std::process::exit(3) }\n")
            .unwrap();
        let error = load(&module).unwrap_err();
        assert!(error.contains("`acme openapi` failed"), "{error}");
        std::fs::write(root.0.join("server/src/main.rs"), "fn main() { let x: u8 = \"\"; }\n")
            .unwrap();
        let error = load(&module).unwrap_err();
        assert!(error.contains("does not build") && error.contains("error"), "{error}");

        let manifest = "[workspace]\nresolver = \"3\"\nmembers = [\"bookmarks\", \"core\"]\n";
        std::fs::write(root.0.join("Cargo.toml"), manifest).unwrap();
        let _ = std::fs::remove_file(root.0.join("Cargo.lock"));
        assert!(load(&module).unwrap().is_none());
    }
}
