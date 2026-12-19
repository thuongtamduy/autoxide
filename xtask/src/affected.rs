//! `cargo xtask test-affected [--base <ref>]`: chạy test của các crate bị sửa và của mọi crate
//! phụ thuộc vào chúng, trên SQLite. Đây là phần test của gate nhanh (`./gate.sh --quick`);
//! gate đầy đủ vẫn chạy toàn bộ test trên cả hai database.
//!
//! "Bị sửa" so với đâu: mặc định so với **cây file của lần chạy xanh gần nhất** (ref cục
//! bộ `refs/autoxide/quick-green`, không bao giờ được push), chưa có thì so với `origin/main` (không có thì `origin/develop`).
//! Trước đây luôn so với `main`: một nhánh đã sửa `kernel` ở commit đầu thì mọi lần gate nhanh về
//! sau chạy lại test của mọi crate, dù commit đó chỉ sửa một module. So với lần xanh gần nhất vẫn
//! đúng: crate không bị chạm có mã nguồn và phụ thuộc y hệt lúc nó đã xanh. `--base <ref>` giữ
//! cách cũ (so với chỗ rẽ nhánh với `<ref>`).
//!
//! Vì sao không dùng `cargo test -p <crate>`: chỉ chọn vài crate thì cargo hợp feature của thư
//! viện theo riêng các crate đó, khác lúc build cả workspace, nên phải build lại sqlx, sea-orm…
//! thành bộ file thứ hai (đo được 87 s cho một module lớn). Cách gom feature cả workspace
//! (`resolver.feature-unification`) còn là tính năng nightly. Vì vậy ở đây build cả workspace —
//! dùng chung cache với gate đầy đủ, cargo chỉ build lại phần đã sửa — rồi chỉ chạy các file
//! test của crate bị ảnh hưởng, giống cách `cargo test` chạy chúng: thư mục làm việc là thư mục
//! crate, có `CARGO_MANIFEST_DIR`. Các file test chạy **song song**: `cargo test` chạy
//! chúng lần lượt, nên một file test chậm làm cả máy ngồi chờ.
//!
//! Chạy test: khi là gate nhanh trên SQLite (không `--keep-env`, không `--shard`) và có `cargo-nextest`
//! (từ 0.9.85; cài mà cũ hơn thì báo lỗi, không lặng lẽ rơi về bộ chạy cũ) thì cả bước build lẫn chạy giao
//! cho `cargo nextest run --filterset …` — cùng bộ test và cùng cách chọn crate, nhưng mỗi test một tiến
//! trình, nhanh hơn nhiều với chương trình test lớn (`autoxide`: 674 s → 203 s).
//! Không có nextest thì dùng bộ chạy nêu ở trên. Gate Postgres (`--keep-env`), `--shard` và CI (archive của
//! nextest do `gate.sh` dựng) không đổi.
//!
//! Doc-test không chạy ở đây (cần `rustdoc`); gate đầy đủ chạy chúng.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use serde::Deserialize;

mod drills;
mod nextest;
pub mod readers;
mod runner;

pub use runner::Shard;
use runner::{Job, Mode, run_parallel, share_postgres, workers};
#[cfg(test)]
use runner::{POSTGRES_CONCURRENT_TESTS, POSTGRES_MIN_THREADS, postgres_threads};

use crate::workspace::Workspace;

/// File ở gốc repo mà đổi thì mọi crate có thể build hoặc chạy khác đi.
const GLOBAL_FILES: &[&str] =
    &["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "clippy.toml", "rustfmt.toml"];
const GLOBAL_DIRS: &[&str] = &[".cargo/"];

#[derive(Debug, PartialEq, Eq)]
pub enum Affected {
    /// Đổi thứ dùng chung (manifest gốc, `Cargo.lock`, toolchain…): chạy mọi test.
    All,
    /// Tên các crate cần chạy test; rỗng khi chỉ sửa tài liệu.
    Crates(BTreeSet<String>),
}

/// Crate bị ảnh hưởng bởi các file `changed` (đường dẫn tương đối so với gốc repo, dùng `/`): crate bị chạm
/// trực tiếp ([`touched`]) cộng mọi crate phụ thuộc vào chúng.
pub fn affected(workspace: &Workspace, changed: &[String]) -> Affected {
    let Affected::Crates(mut crates) = touched(workspace, changed, true) else {
        return Affected::All;
    };
    // Thêm crate phụ thuộc, lặp tới khi không thêm được nữa. Tính mọi loại dependency: crate
    // dùng `testkit` ở `[dev-dependencies]` vẫn phải chạy lại test khi `testkit` đổi.
    loop {
        let before = crates.len();
        for package in &workspace.packages {
            if !crates.contains(&package.name)
                && package.deps.iter().any(|dep| crates.contains(&dep.name))
            {
                crates.insert(package.name.clone());
            }
        }
        if crates.len() == before {
            return Affected::Crates(crates);
        }
    }
}

/// Crate bị chạm TRỰC TIẾP bởi các file `changed`, chưa tính crate phụ thuộc: crate chứa file, crate nhúng file
/// (`include_str!`), và khi `runtime_reads` thì cả crate có test đọc file lúc chạy ([`readers::READERS`]) — bỏ
/// phần này khi chỉ cần biết cái gì được biên dịch vào crate (rustdoc). `All` khi đổi file dùng chung.
pub fn touched(workspace: &Workspace, changed: &[String], runtime_reads: bool) -> Affected {
    let mut included = included_files(workspace);
    included.extend(symlinked_files(workspace));
    let mut crates = BTreeSet::new();
    for file in changed {
        if GLOBAL_FILES.contains(&file.as_str())
            || GLOBAL_DIRS.iter().any(|dir| file.starts_with(dir))
        {
            return Affected::All;
        }
        // Crate có test đọc (bảng `readers::READERS`) hay nhúng file này dù file nằm ngoài thư mục của nó.
        let readers = readers::READERS
            .iter()
            .filter(|_| runtime_reads)
            .filter(|reader| {
                reader.reads.iter().any(|path| {
                    if path.ends_with('/') { file.starts_with(path) } else { file == path }
                })
            })
            .filter_map(|reader| {
                owner(workspace, reader.source).map(|package| package.name.clone())
            })
            .chain(
                included
                    .iter()
                    .filter(|(path, _)| file == path || file.starts_with(&format!("{path}/")))
                    .map(|(_, package)| package.clone()),
            );
        crates.extend(readers);
        // Crate có thư mục dài nhất chứa file; file ngoài mọi crate (tài liệu…) không kéo
        // theo test nào.
        if let Some(package) = owner(workspace, file) {
            crates.insert(package.name.clone());
        }
    }
    Affected::Crates(crates)
}

/// Crate có thư mục dài nhất chứa `file`; `None` với file ngoài mọi crate.
fn owner<'a>(workspace: &'a Workspace, file: &str) -> Option<&'a crate::workspace::Package> {
    workspace
        .packages
        .iter()
        .filter(|package| !package.dir.is_empty() && file.starts_with(&format!("{}/", package.dir)))
        .max_by_key(|package| package.dir.len())
}

/// File nằm NGOÀI thư mục crate mà mã nguồn của crate nhúng lúc biên dịch (`include_str!("…")`,
/// `include_bytes!("…")` với đường dẫn tương đối): (đường dẫn so với gốc repo, tên crate). Đổi file
/// đó là đổi crate — vd `docs/MODULES.md` mà `e2e::module_selection` của `autoxide` so với code.
/// Không đọc được repo (test với workspace giả) thì rỗng.
fn included_files(workspace: &Workspace) -> Vec<(String, String)> {
    let Ok(files) = crate::lengths::rust_files(&workspace.root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for file in files {
        let owner = workspace
            .packages
            .iter()
            .filter(|package| {
                !package.dir.is_empty() && file.starts_with(&format!("{}/", package.dir))
            })
            .max_by_key(|package| package.dir.len());
        let Some(owner) = owner else { continue };
        let Ok(text) = std::fs::read_to_string(workspace.root.join(&file)) else { continue };
        let dir = Path::new(&file).parent().unwrap_or(Path::new(""));
        for literal in included_paths(&text) {
            if let Some(path) = normalize(&dir.join(literal))
                && !path.starts_with(&format!("{}/", owner.dir))
            {
                found.push((path, owner.name.clone()));
            }
        }
    }
    found
}

/// File (hay thư mục) NGOÀI thư mục crate mà một symlink tracked trong thư mục crate trỏ tới: (đích, so với gốc repo;
/// tên crate). Vd `crates/kernel/CHANGELOG.md` → `CHANGELOG.md` gốc, mà kernel nhúng bằng
/// `include_str!("../../CHANGELOG.md")` — đường dẫn trong mã nằm trong crate, nên [`included_files`] không thấy file
/// gốc. Không đọc được repo hay git thì rỗng.
fn symlinked_files(workspace: &Workspace) -> Vec<(String, String)> {
    let Ok(listing) = git(&workspace.root, &["ls-files", "-s"]) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for line in listing.lines() {
        // `<mode> <object> <stage>\t<path>`; 120000 là symlink.
        let Some((meta, link)) = line.split_once('\t') else { continue };
        if !meta.starts_with("120000 ") {
            continue;
        }
        let owner = workspace
            .packages
            .iter()
            .filter(|package| {
                !package.dir.is_empty() && link.starts_with(&format!("{}/", package.dir))
            })
            .max_by_key(|package| package.dir.len());
        let Some(owner) = owner else { continue };
        let Ok(target) = std::fs::read_link(workspace.root.join(link)) else { continue };
        let dir = Path::new(link).parent().unwrap_or(Path::new(""));
        if let Some(path) = normalize(&dir.join(target))
            && !path.starts_with(&format!("{}/", owner.dir))
        {
            found.push((path, owner.name.clone()));
        }
    }
    found
}

/// Đường dẫn trong `include_str!("…")` / `include_bytes!("…")` của một file nguồn.
fn included_paths(text: &str) -> Vec<&str> {
    let mut paths = Vec::new();
    for marker in ["include_str!(\"", "include_bytes!(\""] {
        let mut rest = text;
        while let Some(start) = rest.find(marker) {
            rest = &rest[start + marker.len()..];
            if let Some(end) = rest.find('"') {
                paths.push(&rest[..end]);
            }
        }
    }
    paths
}

/// Bỏ `.` và `..` của một đường dẫn tương đối so với gốc repo, viết bằng `/`; `None` khi nó ra
/// ngoài gốc.
fn normalize(path: &Path) -> Option<String> {
    use std::path::Component;
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts.join("/"))
}

/// `cargo xtask test-filter --base <ref>`: filterset của nextest chọn đúng các crate mà
/// `test-affected --base <ref>` chạy — CI build test một lần thành archive của nextest rồi chạy ở
/// nhiều máy, nên việc chọn crate làm trước, ở máy build.
pub fn filter(workspace: &Workspace, base: &str) -> Result<String, String> {
    let changed = changed_files(&workspace.root, base)?;
    Ok(drills::without_drills(filterset(&affected(workspace, &changed)), &changed))
}

/// Filterset của nextest cho một lựa chọn crate: `all()`, `none()` hay `package(=a) | package(=b)`.
fn filterset(selected: &Affected) -> String {
    match selected {
        Affected::All => "all()".to_owned(),
        Affected::Crates(crates) if crates.is_empty() => "none()".to_owned(),
        Affected::Crates(crates) => {
            crates.iter().map(|name| format!("package(={name})")).collect::<Vec<_>>().join(" | ")
        }
    }
}

/// Cây file của lần `test-affected` xanh gần nhất. Ref cục bộ: `git push` chỉ đẩy nhánh và tag.
const GREEN_REF: &str = "refs/autoxide/quick-green";

/// Mốc để so: chuỗi mô tả cho người đọc và danh sách file đã đổi.
fn changed_since(
    root: &Path,
    base: Option<&str>,
    current: &str,
) -> Result<(String, Vec<String>), String> {
    if let Some(base) = base {
        return Ok((base.to_owned(), changed_files(root, base)?));
    }
    if let Ok(green) = git(root, &["rev-parse", "--verify", "--quiet", GREEN_REF]) {
        let files = git(root, &["diff", "--name-only", "--no-renames", green.trim(), current])?
            .lines()
            .map(str::to_owned)
            .collect();
        return Ok(("the last green run".to_owned(), files));
    }
    let base = default_base(root);
    Ok((base.clone(), changed_files(root, &base)?))
}

/// `keep_env`: chạy trên database và S3 của môi trường (`TEST_DATABASE_URL`, `TEST_S3_ENDPOINT`)
/// như `test-all`, thay vì luôn SQLite — gate của pull request trên CI (`./gate.sh --pr`).
/// Khi đó không ghi mốc "lần xanh gần nhất": mốc đó chỉ dành cho gate nhanh trên SQLite.
pub fn run(
    workspace: &Workspace,
    base: Option<&str>,
    keep_env: bool,
    shard: Shard,
) -> Result<(), String> {
    // Chụp cây file TRƯỚC khi build: xanh thì đúng cây này được ghi là đã xanh.
    let current = snapshot_tree(&workspace.root)?;
    let (base, changed) = changed_since(&workspace.root, base, &current)?;
    let selected = affected(workspace, &changed);
    let dirs: Vec<(String, PathBuf)> = match &selected {
        Affected::All => {
            println!("test-affected: shared build files changed since {base}, running every crate");
            workspace
                .packages
                .iter()
                .map(|package| (package.name.clone(), workspace.root.join(&package.dir)))
                .collect()
        }
        Affected::Crates(crates) if crates.is_empty() => {
            println!("test-affected: no crate changed since {base}, nothing to test");
            if !keep_env && shard.is_whole() {
                git(&workspace.root, &["update-ref", GREEN_REF, &current])?;
            }
            return Ok(());
        }
        Affected::Crates(crates) => {
            println!(
                "test-affected: {} crate(s) changed since {base} or depend on one: {}",
                crates.len(),
                crates.iter().cloned().collect::<Vec<_>>().join(", ")
            );
            workspace
                .packages
                .iter()
                .filter(|package| crates.contains(&package.name))
                .map(|package| (package.name.clone(), workspace.root.join(&package.dir)))
                .collect()
        }
    };

    // Chỉ crate công cụ bị ảnh hưởng (xtask: không phụ thuộc kernel hay module nào, thư viện ngoài
    // chỉ jiff/serde/serde_json) thì dựng riêng chúng: hợp feature khác với cả workspace chỉ làm
    // build lại vài crate nhỏ, còn dựng cả workspace trên máy lạnh mất ~13 phút cho một chương
    // trình test chạy dưới một giây. Có crate khác bị ảnh hưởng thì giữ cách dựng cả workspace.
    let only = match &selected {
        Affected::Crates(crates) => tools_only(workspace, crates),
        Affected::All => None,
    };
    // Gate nhanh (SQLite, chạy cả bộ): chạy bằng nextest nếu có. Đo trên máy 4 nhân với chương trình test của
    // `autoxide` (217 test): libtest 674 s, nextest 203 s — nextest mỗi test một tiến trình nên không dính chung
    // trạng thái của cả chương trình, và chia việc theo từng test thay vì theo từng chương trình. Cùng bộ test
    // với đường dưới (CI cũng chạy bằng nextest); không có nextest thì dùng đường dưới.
    if !keep_env && shard.is_whole() && nextest::available()? {
        let started = Instant::now();
        nextest::run(&workspace.root, &selected, only.as_deref())?;
        git(&workspace.root, &["update-ref", GREEN_REF, &current])?;
        println!("\ntest-affected: all tests passed (nextest) in {:.0?}", started.elapsed());
        return Ok(());
    }
    let jobs: Vec<Job> = build_tests(&workspace.root, only.as_deref())?
        .into_iter()
        .filter_map(|test| {
            let (name, dir) = dirs.iter().find(|(_, dir)| *dir == test.dir)?;
            Some(Job {
                name: name.clone(),
                dir: dir.clone(),
                executable: test.executable,
                threads: 0,
                tests: None,
            })
        })
        .collect();
    let jobs = shard.apply(jobs)?;
    let workers = workers();
    println!("test-affected: running {} test binaries, {workers} at a time", jobs.len());
    let started = Instant::now();
    let mode = if keep_env { Mode::from_env() } else { Mode::SqliteOnly };
    let mut jobs = jobs;
    if matches!(mode, Mode::Postgres) {
        share_postgres(&mut jobs)?;
    }
    let failed = run_parallel(&workspace.root, jobs, workers, &mode)?;
    if failed.is_empty() {
        // Mốc "lần xanh gần nhất" chỉ ghi khi đã chạy hết, không chỉ một phần.
        if !keep_env && shard.is_whole() {
            git(&workspace.root, &["update-ref", GREEN_REF, &current])?;
        }
        println!("\ntest-affected: all test binaries passed in {:.0?}", started.elapsed());
        Ok(())
    } else {
        Err(format!("{} test binaries failed: {}", failed.len(), failed.join(", ")))
    }
}

/// `cargo xtask test-all`: mọi test của workspace trên database của `TEST_DATABASE_URL` (trống là
/// SQLite), các file test chạy song song — phần test của gate đầy đủ. `--doc` chạy thêm
/// doc-test (gate chạy một lần, ở lượt SQLite; chia phần thì chỉ phần đầu chạy).
pub fn run_all(workspace: &Workspace, doc: bool, shard: Shard) -> Result<(), String> {
    let workers = workers();
    let mode = Mode::from_env();
    let jobs: Vec<Job> = build_tests(&workspace.root, None)?
        .into_iter()
        .filter_map(|test| {
            let package = workspace
                .packages
                .iter()
                .find(|package| workspace.root.join(&package.dir) == test.dir)?;
            Some(Job {
                name: package.name.clone(),
                dir: test.dir,
                executable: test.executable,
                threads: 0,
                tests: None,
            })
        })
        .collect();
    let mut jobs = shard.apply(jobs)?;
    if matches!(mode, Mode::Postgres) {
        share_postgres(&mut jobs)?;
    }
    println!("test-all: running {} test binaries, {workers} at a time", jobs.len());
    let started = Instant::now();
    let failed = run_parallel(&workspace.root, jobs, workers, &mode)?;
    if !failed.is_empty() {
        return Err(format!("{} test binaries failed: {}", failed.len(), failed.join(", ")));
    }
    println!("\ntest-all: all test binaries passed in {:.0?}", started.elapsed());
    if doc && shard.index == 1 {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let status = without_cargo_run_env(&mut Command::new(&cargo))
            .args(["test", "--workspace", "--locked", "--doc"])
            .current_dir(&workspace.root)
            .status()
            .map_err(|error| format!("cannot run `{cargo} test --doc`: {error}"))?;
        if !status.success() {
            return Err("doc tests failed (see above)".to_owned());
        }
    }
    Ok(())
}

/// Cây file (git tree) của thư mục làm việc như nó đang có: file đã commit, đã sửa, file mới
/// (trừ file bị `.gitignore`), không tính file đã xoá. Dùng một index tạm riêng nên không đụng
/// tới phần người dùng đã `git add`.
fn snapshot_tree(root: &Path) -> Result<String, String> {
    let git_dir = git(root, &["rev-parse", "--absolute-git-dir"])?;
    let index = PathBuf::from(git_dir.trim()).join("autoxide-test-affected.index");
    let index = index.to_str().ok_or("the git directory path is not UTF-8")?.to_owned();
    let with_index = |args: &[&str]| -> Result<String, String> {
        git_with(root, args, &[("GIT_INDEX_FILE", index.as_str())])
    };
    with_index(&["read-tree", "HEAD"])?;
    with_index(&["add", "--all", "--", "."])?;
    let tree = with_index(&["write-tree"])?;
    Ok(tree.trim().to_owned())
}

/// Chưa có lần xanh nào thì so với `origin/main` (bản đã lên GitHub); máy chỉ fetch `develop` (máy cloud) thì
/// `origin/develop`, rồi `main` — trước đây `origin/main` vắng mặt làm `git merge-base` lỗi.
fn default_base(root: &Path) -> String {
    ["origin/main", "origin/develop"]
        .into_iter()
        .find(|base| git(root, &["rev-parse", "--verify", "--quiet", base]).is_ok())
        .unwrap_or("main")
        .to_owned()
}

/// File đã đổi kể từ chỗ rẽ nhánh với `base`: đã commit, đã stage, chưa stage và file mới.
pub fn changed_files(root: &Path, base: &str) -> Result<Vec<String>, String> {
    let merge_base = git(root, &["merge-base", "HEAD", base])?;
    // `--no-renames`: file đổi tên hiện cả đường cũ (xoá) lẫn mới (thêm), không giấu dòng đã xoá ở đường cũ.
    let mut files: Vec<String> =
        git(root, &["diff", "--name-only", "--no-renames", merge_base.trim()])?
            .lines()
            .map(str::to_owned)
            .collect();
    files.extend(
        git(root, &["ls-files", "--others", "--exclude-standard"])?.lines().map(str::to_owned),
    );
    Ok(files)
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    git_with(root, args, &[])
}

fn git_with(root: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .envs(env.iter().copied())
        .current_dir(root)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| format!("git output is not UTF-8: {error}"))
}

/// Bỏ các biến `cargo run` đặt cho chính xtask (`CARGO_MANIFEST_DIR`, `CARGO_PKG_*`…).
///
/// Vì sao: build script của vài thư viện (vd `ring`) khai `rerun-if-env-changed` cho các biến
/// này, và cargo so giá trị trong môi trường của chính nó. Để nguyên thì cargo gọi từ xtask
/// thấy chúng khác với cargo gọi thẳng từ `gate.sh`, nên build lại `ring` cùng mọi thứ phụ
/// thuộc vào nó (khoảng 36 crate) mỗi lần đổi qua lại.
pub(crate) fn without_cargo_run_env(command: &mut Command) -> &mut Command {
    for (name, _) in std::env::vars_os() {
        let Some(name) = name.to_str() else { continue };
        if name.starts_with("CARGO_PKG_")
            || name.starts_with("CARGO_MANIFEST_")
            || matches!(
                name,
                "CARGO_CRATE_NAME" | "CARGO_BIN_NAME" | "CARGO_PRIMARY_PACKAGE" | "OUT_DIR"
            )
        {
            command.env_remove(name);
        }
    }
    command
}

struct TestBinary {
    executable: PathBuf,
    /// Thư mục crate chứa test này.
    dir: PathBuf,
}

// Đúng những trường cần của từng dòng JSON mà `cargo --message-format=json` in ra.
#[derive(Deserialize)]
struct Message {
    reason: String,
    manifest_path: Option<PathBuf>,
    executable: Option<PathBuf>,
    profile: Option<Profile>,
}

#[derive(Deserialize)]
struct Profile {
    test: bool,
}

/// Tên các crate được chọn nếu TẤT CẢ đều là crate công cụ (`xtask`, `crates/cli`); không thì `None`.
fn tools_only(workspace: &Workspace, crates: &BTreeSet<String>) -> Option<Vec<String>> {
    let selected: Vec<&crate::workspace::Package> =
        workspace.packages.iter().filter(|package| crates.contains(&package.name)).collect();
    let all_tools = !selected.is_empty()
        && selected.iter().all(|package| {
            matches!(package.role, crate::workspace::Role::Tool | crate::workspace::Role::Cli)
        });
    all_tools.then(|| selected.iter().map(|package| package.name.clone()).collect())
}

/// Build file test của workspace (như gate đầy đủ, để dùng chung cache) hay chỉ của `only` (xem
/// [`tools_only`]) và trả danh sách.
fn build_tests(root: &Path, only: Option<&[String]>) -> Result<Vec<TestBinary>, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let mut scope: Vec<&str> = vec!["--workspace"];
    if let Some(names) = only {
        scope = names.iter().flat_map(|name| ["-p", name.as_str()]).collect();
    }
    let output = without_cargo_run_env(&mut Command::new(&cargo))
        .args(["test"])
        .args(&scope)
        .args([
            "--locked",
            "--no-run",
            // Lỗi biên dịch vẫn in ra stderr như thường; stdout chỉ còn JSON để đọc.
            "--message-format=json-render-diagnostics",
        ])
        .current_dir(root)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cannot run `{cargo} test`: {error}"))?;
    if !output.status.success() {
        return Err("building the tests failed (see the errors above)".to_owned());
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|error| format!("cargo output is not UTF-8: {error}"))?;
    Ok(stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Message>(line).ok())
        .filter(|message| message.reason == "compiler-artifact")
        .filter(|message| message.profile.as_ref().is_some_and(|profile| profile.test))
        .filter_map(|message| {
            let dir = message.manifest_path?.parent()?.to_path_buf();
            Some(TestBinary { executable: message.executable?, dir })
        })
        .collect())
}

#[cfg(test)]
mod tests;
