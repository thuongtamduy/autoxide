//! `cargo xtask upgrade-test [--from <tag>] [--binary <path>] [--database sqlite|postgres|both] [--print-tag |
//! --build-only]`: chạy test nâng cấp (`crates/app/tests/integration/upgrade.rs`) — bản phát hành trước ghi dữ liệu,
//! bản hiện tại đọc lại trên cùng database.
//!
//! 1. Tag cũ: `--from`, không có (hay `previous`) thì tag phát hành gần nhất trước HEAD (như `api-diff`; HEAD chính
//!    là một tag thì lấy tag trước nó); `oldest` là bản cũ nhất `autoxide upgrade` còn nâng được
//!    (`OLDEST_UPGRADE_FROM` trong `crates/app/src/compatibility.rs`) — ma trận nâng cấp của CI chạy cả hai.
//!    Từ bản trước thì test còn chạy thêm các kịch bản chỉ hứa cho một bước nâng (`TEST_UPGRADE_PREVIOUS`):
//!    bản cũ và bản mới chạy song song sau migration mở rộng, nhiều khách có database riêng.
//! 2. Binary cũ: `--binary`; không có thì `target/release-binaries/<tag>/autoxide`, chưa có file đó thì dựng từ tag
//!    (`git worktree add` → `cargo build --release`) rồi để lại ở đó. Phát hành chỉ là tag, không có gì để tải; tag
//!    không đổi nên mỗi tag chỉ dựng một lần, và CI giữ thư mục đó trong cache theo tên tag.
//! 3. `cargo test -p autoxide --test integration upgrade::` với `TEST_UPGRADE_BINARY`: trên SQLite, rồi trên
//!    Postgres (`GATE_POSTGRES_URL`, không có thì dựng container như `gate.sh`).
//!
//! `--print-tag` chỉ in tag của bước 1 (không có gì để nâng từ đó thì in dòng trống), `--build-only` dừng sau bước 2:
//! hai bước CI cần để đặt khoá cache và dựng trước binary cho mọi máy của ma trận.
//!
//! Dựng bản release của tag cũ lâu: chạy trong job `upgrade` của CI và lúc phát hành, không trong `./gate.sh`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Image Postgres khi phải tự dựng (cùng mặc định với `gate.sh`).
const POSTGRES_IMAGE: &str = "postgres:19-alpine";

/// Database cần chạy test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Databases {
    Sqlite,
    Postgres,
    Both,
}

impl Databases {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sqlite" => Some(Databases::Sqlite),
            "postgres" => Some(Databases::Postgres),
            "both" => Some(Databases::Both),
            _ => None,
        }
    }
}

/// Làm tới đâu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Chuẩn bị binary cũ rồi chạy test.
    Test,
    /// Chỉ in tag của bản cũ.
    PrintTag,
    /// Chỉ chuẩn bị binary cũ.
    BuildOnly,
}

/// Tham số của lệnh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub from: Option<String>,
    pub binary: Option<String>,
    pub databases: Databases,
    pub mode: Mode,
}

/// Đọc tham số sau `upgrade-test`.
pub fn parse(args: &[&str]) -> Result<Options, String> {
    let mut options =
        Options { from: None, binary: None, databases: Databases::Both, mode: Mode::Test };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value =
            || args.next().map(|value| (*value).to_owned()).ok_or(format!("{arg} needs a value"));
        match *arg {
            "--from" => options.from = Some(value()?),
            "--binary" => options.binary = Some(value()?),
            "--print-tag" => options.mode = Mode::PrintTag,
            "--build-only" => options.mode = Mode::BuildOnly,
            "--database" => {
                let text = value()?;
                options.databases = Databases::parse(&text).ok_or(format!(
                    "--database takes `sqlite`, `postgres` or `both`, not `{text}`"
                ))?;
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    if options.binary.is_some() && (options.from.is_some() || options.mode != Mode::Test) {
        return Err("--binary names the old release itself: do not combine it with --from, \
                    --print-tag or --build-only"
            .to_owned());
    }
    Ok(options)
}

/// Chỗ để binary của `tag`, tính từ gốc repo. Workflow `ci.yml` giữ đúng thư mục này trong cache.
pub fn binary_path(tag: &str) -> PathBuf {
    Path::new("target/release-binaries").join(tag).join("autoxide")
}

fn run_command(command: &mut Command, what: &str) -> Result<(), String> {
    let status = command.status().map_err(|error| format!("cannot run {what}: {error}"))?;
    if status.success() { Ok(()) } else { Err(format!("{what} failed ({status})")) }
}

fn output(command: &mut Command) -> Option<String> {
    let output = command.output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    output(Command::new("git").current_dir(root).args(args))
}

/// Tag phát hành gần nhất **trước** HEAD; `None` khi chưa có bản phát hành nào trước HEAD (dự án đánh số lại từ
/// 0.0.1: trước bản đầu tiên không có gì để nâng từ đó).
fn previous_tag(root: &Path) -> Result<Option<String>, String> {
    let Some(last) = crate::api_diff::last_release_tag(root)? else {
        return Ok(None);
    };
    let at_head = git(root, &["rev-list", "-n", "1", &last]) == git(root, &["rev-parse", "HEAD"]);
    if !at_head {
        return Ok(Some(last));
    }
    Ok(git(
        root,
        &[
            "describe",
            "--tags",
            "--abbrev=0",
            "--match",
            "v[0-9]*.[0-9]*.[0-9]*",
            &format!("{last}^"),
        ],
    ))
}

/// `tag` có trong repo và không phải chính HEAD (nâng từ chính nó thì không có gì để kiểm).
fn earlier_release(root: &Path, tag: &str) -> bool {
    let Some(commit) = git(root, &["rev-list", "-n", "1", tag]) else {
        return false;
    };
    Some(commit) != git(root, &["rev-parse", "HEAD"])
}

/// Biến môi trường có giá trị (công cụ của người phát triển, không phải cấu hình chương trình).
fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Binary của bản cũ: đã dựng trước đó, hay dựng từ tag.
fn old_binary(root: &Path, tag: &str) -> Result<PathBuf, String> {
    let binary = root.join(binary_path(tag));
    if binary.is_file() {
        println!("upgrade-test: using {} built earlier", binary.display());
        return Ok(binary);
    }
    let directory =
        std::env::temp_dir().join(format!("autoxide-upgrade-{tag}-{}", std::process::id()));
    let worktree = Worktree::add(root, &directory, tag)?;
    println!("upgrade-test: building {tag} from its tag (a release build; this takes a while)");
    // Dựng bằng toolchain mà tag đó ghim (`rust-toolchain.toml` của nó): `cargo xtask` chạy qua rustup nên đã đặt
    // `RUSTUP_TOOLCHAIN` của bản hiện tại, phải bỏ đi, và gọi `cargo` của rustup chứ không phải `$CARGO`. `target/`
    // nằm trong worktree để mất cùng nó: chỉ binary được giữ lại.
    let tool = |name: &str| {
        let mut command = Command::new(name);
        command
            .current_dir(&worktree.0)
            .env_remove("RUSTUP_TOOLCHAIN")
            .env("CARGO_TARGET_DIR", worktree.0.join("target"));
        command
    };
    run_command(tool("rustup").args(["toolchain", "install"]), "rustup toolchain install")?;
    run_command(
        tool("cargo").args(["build", "--release", "--locked", "-p", "autoxide"]),
        "cargo build of the old release",
    )?;
    // Chép sang tên tạm rồi đổi tên: lần chạy bị ngắt giữa chừng không để lại một binary cụt mà lần sau tưởng là đủ.
    let partial = binary.with_extension("partial");
    std::fs::create_dir_all(root.join("target/release-binaries").join(tag))
        .and_then(|()| std::fs::copy(worktree.0.join("target/release/autoxide"), &partial))
        .and_then(|_| std::fs::rename(&partial, &binary))
        .map_err(|error| format!("cannot keep {}: {error}", binary.display()))?;
    Ok(binary)
}

/// Worktree tạm của tag cũ; gỡ khi xong.
struct Worktree(PathBuf, PathBuf);

impl Worktree {
    fn add(root: &Path, directory: &Path, tag: &str) -> Result<Self, String> {
        let path = directory.display().to_string();
        run_command(
            Command::new("git").current_dir(root).args(["worktree", "add", "--detach", &path, tag]),
            "git worktree add",
        )?;
        Ok(Worktree(directory.to_owned(), root.to_owned()))
    }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        let path = self.0.display().to_string();
        let _ = Command::new("git")
            .current_dir(&self.1)
            .args(["worktree", "remove", "--force", &path])
            .status();
    }
}

/// Container Postgres tự dựng; gỡ khi xong.
struct Postgres(String);

impl Drop for Postgres {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "--force", "--volumes", &self.0]).output();
    }
}

fn start_postgres() -> Result<(Postgres, String), String> {
    let name = format!("autoxide-upgrade-postgres-{}", std::process::id());
    let password = "postgres";
    run_command(
        Command::new("docker").args([
            "run",
            "--detach",
            "--name",
            &name,
            "--env",
            &format!("POSTGRES_PASSWORD={password}"),
            "--publish",
            "127.0.0.1::5432",
            POSTGRES_IMAGE,
        ]),
        "docker run postgres",
    )?;
    let container = Postgres(name);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60) {
        let ready = Command::new("docker")
            .args([
                "exec",
                &container.0,
                "pg_isready",
                "--quiet",
                "-h",
                "127.0.0.1",
                "-U",
                "postgres",
            ])
            .status()
            .is_ok_and(|status| status.success());
        if ready
            && let Some(port) =
                output(Command::new("docker").args(["port", &container.0, "5432/tcp"])).and_then(
                    |line| {
                        line.lines()
                            .next()
                            .and_then(|line| line.rsplit_once(':'))
                            .map(|(_, port)| port.to_owned())
                    },
                )
        {
            let url = format!("postgres://postgres:{password}@127.0.0.1:{port}/postgres");
            return Ok((container, url));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err("Postgres did not become ready within 60 seconds".to_owned())
}

/// Tag phát hành của `--from`: `0.21.0` và `v0.21.0` là một (tag luôn có `v`).
pub fn release_tag(given: &str) -> String {
    if given.starts_with('v') { given.to_owned() } else { format!("v{given}") }
}

/// `vX.Y.Z` của `OLDEST_UPGRADE_FROM` trong `crates/app/src/compatibility.rs` (một nguồn duy nhất).
pub fn oldest_tag(root: &Path) -> Result<String, String> {
    let path = root.join("crates/app/src/compatibility.rs");
    let source = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    oldest_in(&source).ok_or(format!("no `OLDEST_UPGRADE_FROM` in {}", path.display()))
}

fn oldest_in(source: &str) -> Option<String> {
    let line = source.lines().find(|line| line.contains("const OLDEST_UPGRADE_FROM"))?;
    let version = line.split('"').nth(1)?;
    Some(format!("v{version}"))
}

fn cargo_test(
    root: &Path,
    binary: &Path,
    database_url: Option<&str>,
    previous: bool,
) -> Result<(), String> {
    let cargo = variable("CARGO").unwrap_or_else(|| "cargo".to_owned());
    let mut command = Command::new(cargo);
    command
        .current_dir(root)
        // Test tích hợp của `autoxide` là một chương trình (`tests/integration/`):
        // lọc đúng module `upgrade` của nó.
        .args([
            "test",
            "--locked",
            "-p",
            "autoxide",
            "--test",
            "integration",
            "upgrade::",
            "--",
            "--nocapture",
        ])
        .env("TEST_UPGRADE_BINARY", binary)
        .env("TEST_UPGRADE_PREVIOUS", if previous { "true" } else { "false" })
        .env_remove("TEST_DATABASE_URL");
    if let Some(url) = database_url {
        command.env("TEST_DATABASE_URL", url);
    }
    run_command(&mut command, "cargo test --test integration upgrade::")
}

/// Tag của bản cũ và nó có phải bản ngay trước HEAD không; `None` khi không có gì để nâng từ đó.
fn old_release(root: &Path, from: Option<&str>) -> Result<Option<(String, bool)>, String> {
    // Tag của bản trước chỉ đọc khi cần: `--from vX.Y.Z` nêu thẳng chạy được cả khi không xác định được bản ngay trước
    // (khi đó coi như không phải bản ngay trước, kịch bản chỉ-từ-bản-trước bỏ qua).
    let is_previous = |tag: &str| matches!(previous_tag(root), Ok(Some(last)) if last == tag);
    match from {
        None | Some("previous") => {
            let tag = previous_tag(root)?;
            if tag.is_none() {
                eprintln!(
                    "upgrade-test: no release tag before HEAD (no earlier release yet): nothing to \
                     upgrade from, skipped"
                );
            }
            Ok(tag.map(|tag| (tag, true)))
        }
        Some("oldest") => {
            let tag = oldest_tag(root)?;
            if !earlier_release(root, &tag) {
                eprintln!(
                    "upgrade-test: the oldest supported release {tag} has no tag before HEAD: nothing \
                     to upgrade from, skipped"
                );
                return Ok(None);
            }
            let previous = is_previous(&tag);
            Ok(Some((tag, previous)))
        }
        Some(given) => {
            let tag = release_tag(given);
            let previous = is_previous(&tag);
            Ok(Some((tag, previous)))
        }
    }
}

/// Chạy lệnh. `Ok(())` khi test xanh trên mọi database đã chọn, hay khi không có gì để nâng từ đó (có thông báo).
pub fn run(root: &Path, options: &Options) -> Result<(), String> {
    // `--binary` nêu thẳng bản cũ: coi như bản trước (người gọi tự chọn).
    let (binary, previous) = if let Some(binary) = &options.binary {
        // Test chạy ở thư mục khác: đường dẫn phải tuyệt đối.
        let binary = std::fs::canonicalize(binary)
            .map_err(|error| format!("cannot find the binary {binary}: {error}"))?;
        (binary, true)
    } else {
        let release = old_release(root, options.from.as_deref())?;
        if options.mode == Mode::PrintTag {
            println!("{}", release.map(|(tag, _)| tag).unwrap_or_default());
            return Ok(());
        }
        let Some((tag, previous)) = release else {
            return Ok(());
        };
        println!(
            "upgrade-test: upgrading from {tag}{}",
            if previous { " (the previous release)" } else { "" }
        );
        (old_binary(root, &tag)?, previous)
    };
    if options.mode == Mode::BuildOnly {
        println!("upgrade-test: {} is ready", binary.display());
        return Ok(());
    }
    if matches!(options.databases, Databases::Sqlite | Databases::Both) {
        println!("upgrade-test: SQLite");
        cargo_test(root, &binary, None, previous)?;
    }
    if matches!(options.databases, Databases::Postgres | Databases::Both) {
        match variable("GATE_POSTGRES_URL") {
            Some(url) => {
                println!("upgrade-test: Postgres (GATE_POSTGRES_URL)");
                cargo_test(root, &binary, Some(&url), previous)?;
            }
            None => {
                println!("upgrade-test: Postgres ({POSTGRES_IMAGE} in Docker)");
                let (_container, url) = start_postgres()?;
                cargo_test(root, &binary, Some(&url), previous)?;
            }
        }
    }
    println!("upgrade-test: green");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_tham_so() {
        assert_eq!(
            parse(&[]).unwrap(),
            Options { from: None, binary: None, databases: Databases::Both, mode: Mode::Test }
        );
        assert_eq!(
            parse(&["--from", "v0.13.0", "--database", "postgres"]).unwrap(),
            Options {
                from: Some("v0.13.0".to_owned()),
                binary: None,
                databases: Databases::Postgres,
                mode: Mode::Test
            }
        );
        assert_eq!(parse(&["--binary", "x"]).unwrap().binary.as_deref(), Some("x"));
        assert_eq!(parse(&["--from", "oldest", "--print-tag"]).unwrap().mode, Mode::PrintTag);
        assert_eq!(parse(&["--build-only"]).unwrap().mode, Mode::BuildOnly);
        assert!(parse(&["--binary", "x", "--from", "oldest"]).unwrap_err().contains("--from"));
        assert!(parse(&["--database", "mysql"]).unwrap_err().contains("sqlite"));
        assert!(parse(&["--from"]).unwrap_err().contains("needs a value"));
        assert!(parse(&["--fast"]).unwrap_err().contains("unknown"));
    }

    #[test]
    fn tag_co_hay_khong_co_v_la_mot() {
        assert_eq!(release_tag("0.21.0"), "v0.21.0");
        assert_eq!(release_tag("v0.21.0"), "v0.21.0");
    }

    #[test]
    fn ban_cu_nhat_lay_tu_bang_tuong_thich() {
        assert_eq!(
            oldest_in("pub(crate) const OLDEST_UPGRADE_FROM: &str = \"0.14.0\";").as_deref(),
            Some("v0.14.0")
        );
        assert_eq!(oldest_in("nothing"), None);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(oldest_tag(&root).unwrap().starts_with("v0."));
    }

    /// Cache của `ci.yml` chỉ có ích khi nó giữ đúng chỗ lệnh này để binary, và ba lần dùng cùng một khoá.
    #[test]
    fn ci_giu_dung_thu_muc_binary_trong_cache() {
        assert_eq!(binary_path("v0.7.0"), Path::new("target/release-binaries/v0.7.0/autoxide"));
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let ci = std::fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
        for line in [
            "path: target/release-binaries/${{ steps.tag.outputs.tag }}\n",
            "key: release-binary-ubuntu-24.04-${{ runner.arch }}-${{ steps.tag.outputs.tag }}\n",
        ] {
            assert_eq!(ci.matches(line).count(), 3, "{line}");
        }
    }
}
