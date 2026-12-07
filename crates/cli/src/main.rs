//! `cargo autoxide`: tạo repo module Autoxide (`new`), kiểm module theo luật của core (`check`) và chuyển module viết
//! cho 0.21 sang hợp đồng 1.0 (`upgrade`), không cần mã nguồn core. Cài: `cargo install autoxide-cli`; cargo chạy binary `cargo-autoxide` khi gõ `cargo autoxide …`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use autoxide_cli::scaffold::{self, CoreSource};
use autoxide_cli::template::Template;
use clap::{Parser, Subcommand, ValueEnum};

/// Phiên bản của chính công cụ = phiên bản core mà khuôn nhúng khớp (cùng phát hành một lượt).
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Create and check Autoxide modules.
#[derive(Debug, Parser)]
#[command(name = "cargo autoxide", bin_name = "cargo autoxide", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create the repository of a new module: the module, a server that runs it next to the official modules,
    /// tests on SQLite and PostgreSQL, CI, README and rules for AI agents.
    New(NewArgs),
    /// Check the modules of a repository (or one module crate) against the rules of the core.
    Check {
        /// The repository made by `cargo autoxide new`, or the folder of one module crate.
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Skip building each module on its own (`cargo check --lib`), which catches use of items only the test kit
        /// or the server may use.
        #[arg(long)]
        no_build: bool,
    },
    /// Move a module repository written against Autoxide 0.21 to the 1.0 contract: make the mechanical changes
    /// (library paths, `#[endpoint]`, `routes![…]`, `StartContext`, Cargo.toml) and list what is left to change by
    /// hand, each with the section of docs/UPGRADING-1.0.md that explains it.
    Upgrade {
        /// The repository (workspace) or the folder of one crate.
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Only show what would change; write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Run even when the git working tree has uncommitted changes.
        #[arg(long)]
        allow_dirty: bool,
    },
}

#[derive(Debug, clap::Args)]
struct NewArgs {
    /// Name of the module, plural, lowercase with `_` (e.g. `bookmarks`, `reading_lists`); it prefixes its tables
    /// and routes (`/api/v1/<module>`).
    module: String,
    /// Name of one record, singular (e.g. `bookmark`). Default: the module name without its final `s`.
    #[arg(long)]
    entity: Option<String>,
    /// Folder to create. Default: `./<module>`.
    #[arg(long)]
    dir: Option<PathBuf>,
    /// Database written in `.env.example` for running the server.
    #[arg(long, value_enum, default_value_t = Database::Sqlite)]
    db: Database,
    /// Build against an Autoxide checkout at this folder instead of the release tag `v<version of this tool>`
    /// (for trying unreleased core changes).
    #[arg(long, value_name = "DIR")]
    core_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Database {
    Sqlite,
    Postgres,
}

fn main() -> ExitCode {
    // `cargo autoxide new x` chạy `cargo-autoxide autoxide new x`: bỏ chữ `autoxide` cargo chèn vào, để gọi thẳng
    // `cargo-autoxide new x` cũng được.
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "autoxide") {
        args.remove(1);
    }
    let cli = Cli::parse_from(args);
    let result = match cli.command {
        Command::New(args) => new(&args),
        Command::Check { dir, no_build } => check(&dir, no_build),
        Command::Upgrade { dir, dry_run, allow_dirty } => upgrade(&dir, dry_run, allow_dirty),
    };
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn new(args: &NewArgs) -> Result<ExitCode, String> {
    let module = args.module.as_str();
    let template = Template::embedded()?;
    let entity = match &args.entity {
        Some(entity) => entity.clone(),
        None => {
            // Tên module sai luật hay đụng module chính thức thì báo điều đó trước (tên thực thể tạm chỉ để kiểm).
            scaffold::validate(module, &format!("{module}_item"), &template.modules)?;
            scaffold::singular(module).ok_or_else(|| {
                format!(
                    "cannot guess the singular of `{module}`; give it with --entity (e.g. `cargo autoxide new \
                     {module} --entity <one_record>`)"
                )
            })?
        }
    };
    let dir = args.dir.clone().unwrap_or_else(|| PathBuf::from(module));
    let core_dir = match &args.core_path {
        Some(path) => Some(
            std::fs::canonicalize(path)
                .map_err(|error| format!("--core-path {}: {error}", path.display()))?,
        ),
        None => None,
    };
    let core = match &core_dir {
        Some(path) => CoreSource::Path(path),
        None => CoreSource::Tag(VERSION),
    };
    let written = scaffold::generate_external(&template, &dir, module, &entity, &core)?;
    std::fs::write(dir.join(".env.example"), env_example(args.db))
        .map_err(|error| format!("cannot write {}: {error}", dir.join(".env.example").display()))?;
    // Tên mới dài / ngắn hơn tên khuôn làm lệch định dạng (thứ tự import, độ dài dòng): định dạng lại để khung sinh
    // ra qua `cargo fmt --check` của `check.sh` ngay. Không có rustfmt thì chỉ báo.
    let formatted = std::process::Command::new("cargo")
        .args(["fmt", "--all"])
        .current_dir(&dir)
        .status()
        .is_ok_and(|status| status.success());
    if !formatted {
        eprintln!("warning: `cargo fmt --all` failed in {}; run it there yourself", dir.display());
    }
    let source = match &core_dir {
        Some(path) => format!("the Autoxide checkout at {}", path.display()),
        None => format!("Autoxide {VERSION} (git tag v{VERSION})"),
    };
    let shown = dir.display();
    println!(
        "Created {shown} ({} files): module `{module}` (one record: `{entity}`) and the server `acme`.",
        written.len() + 1
    );
    println!("It builds on {source}.");
    println!();
    println!("Next:");
    println!("  1. cd {shown} && git init");
    println!(
        "  2. ./check.sh                 format, lints, tests on SQLite (first build takes a few minutes)"
    );
    println!(
        "     POSTGRES_URL=postgres://user:password@localhost:5432/postgres ./check.sh   (also PostgreSQL)"
    );
    println!("  3. cargo run -p acme-server -- migrate up && cargo run -p acme-server -- serve");
    println!("  4. Rewrite the table, service, descriptions and locales/vi.json for your feature;");
    println!("     rename `acme` to your own name. AGENTS.md holds the rules for AI agents.");
    println!("  5. cargo autoxide check       the rules of the core, with how to fix each finding");
    println!("  6. Push: .github/workflows/ci.yml runs check.sh on SQLite and PostgreSQL.");
    Ok(ExitCode::SUCCESS)
}

/// `.env.example` của repo sinh ra: database của máy chủ `acme`.
fn env_example(database: Database) -> String {
    let url = match database {
        Database::Sqlite => "sqlite://data/acme.sqlite",
        Database::Postgres => "postgres://postgres:postgres@127.0.0.1:5432/acme",
    };
    format!(
        "# Settings of the `acme` server. Copy to `.env` (never commit `.env`) and adjust.\n\
         # Every setting with its default: cargo run -p acme-server -- config --env-example\n\
         DATABASE_URL={url}\n\
         # Tests do not read this file: they run on SQLite, and on PostgreSQL with\n\
         #   POSTGRES_URL=postgres://user:password@127.0.0.1:5432/postgres ./check.sh\n"
    )
}

fn check(dir: &Path, no_build: bool) -> Result<ExitCode, String> {
    let mut total = 0;
    for crate_dir in autoxide_cli::check::find_modules(dir)? {
        let (module, mut violations) = autoxide_cli::check::check(&crate_dir)?;
        if !no_build {
            violations.extend(autoxide_cli::check::compile_alone(&crate_dir)?);
        }
        let shown = crate_dir.display();
        if violations.is_empty() {
            println!("module `{module}` ({shown}): no violations");
            continue;
        }
        for violation in &violations {
            eprintln!("{shown}: {violation}");
        }
        eprintln!("module `{module}` ({shown}): {} violation(s)", violations.len());
        total += violations.len();
    }
    Ok(if total == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// Đường dẫn tới hướng dẫn nâng cấp của đúng bản phát hành của công cụ.
fn guide_url(section: &str) -> String {
    format!(
        "https://github.com/thuongtamduy/autoxide/blob/v{VERSION}/{}#{section}",
        autoxide_cli::upgrade::GUIDE
    )
}

fn upgrade(dir: &Path, dry_run: bool, allow_dirty: bool) -> Result<ExitCode, String> {
    // Như `cargo fix`: sửa trên cây git sạch để `git diff` cho thấy đúng phần công cụ đổi, và lùi lại được.
    if !dry_run && !allow_dirty {
        let status = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(dir)
            .output();
        if let Ok(output) = status
            && output.status.success()
            && !output.stdout.is_empty()
        {
            return Err(format!(
                "{} has uncommitted changes: commit or stash them first (so `git diff` shows what the upgrade \
                 changed), or pass --allow-dirty",
                dir.display()
            ));
        }
    }
    let results = autoxide_cli::upgrade::plan(dir)?;
    if !dry_run {
        autoxide_cli::upgrade::write(&results)?;
    }
    let verb = if dry_run { "would change" } else { "changed" };
    let (mut changed, mut findings) = (0, 0);
    for result in &results {
        let shown = result.path.strip_prefix(dir).unwrap_or(&result.path).display();
        if result.new_text.is_some() {
            changed += 1;
            let what: Vec<String> = result
                .changes
                .iter()
                .map(|(change, count)| format!("{count} × {change}"))
                .collect();
            println!("{shown}: {verb}: {}", what.join("; "));
        }
        for finding in &result.findings {
            findings += 1;
            eprintln!(
                "{shown}:{}: [upgrade:{}] {}",
                finding.line, finding.section, finding.message
            );
            eprintln!("    how: {}", guide_url(finding.section));
        }
    }
    println!();
    println!(
        "{changed} file(s) {verb}; {findings} place(s) to change by hand (listed above). The guide: {}",
        guide_url("")
    );
    if !dry_run && changed > 0 {
        println!(
            "Next: cargo fmt --all && cargo check --workspace --all-targets, then fix what the compiler reports"
        );
        println!(
            "      with the guide; run `cargo autoxide upgrade` again until it lists nothing."
        );
    }
    let done = findings == 0 && (!dry_run || changed == 0);
    Ok(if done { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}
