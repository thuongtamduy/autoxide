//! `cargo xtask migration-schema [--postgres <url>]` (D-20261126-migration-rewrite-proof, D-20261130-migration-schema-files):
//! sinh lại file chụp catalog schema sau từng migration `xtask/migration-schema/<module>.<database>.txt`. Chạy test
//! `e2e::migration_schema` của crate `autoxide` trên SQLite (và Postgres khi có URL — tham số `--postgres` hay
//! `TEST_DATABASE_URL` trỏ Postgres); test ghi bản mới `….txt.new` khi lệch, lệnh này đặt chúng vào chỗ file cũ.

use std::path::Path;
use std::process::Command;

use crate::affected::without_cargo_run_env;

pub const DIRECTORY: &str = "xtask/migration-schema";

pub fn run(root: &Path, postgres: Option<&str>) -> Result<(), String> {
    let postgres = postgres.map(str::to_owned).or_else(|| {
        std::env::var("TEST_DATABASE_URL")
            .ok()
            .filter(|url| url.starts_with("postgres:") || url.starts_with("postgresql:"))
    });
    let mut databases: Vec<(&str, Option<String>)> = vec![("SQLite", None)];
    if let Some(url) = postgres {
        databases.push(("Postgres", Some(url)));
    } else {
        println!(
            "migration-schema: no Postgres URL (`--postgres <url>` or TEST_DATABASE_URL): SQLite files only"
        );
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    for (label, url) in databases {
        let mut command = Command::new(&cargo);
        without_cargo_run_env(&mut command)
            .args(["test", "-p", "autoxide", "--lib", "--locked", "e2e::migration_schema"])
            .current_dir(root);
        match &url {
            Some(url) => command.env("TEST_DATABASE_URL", url),
            None => command.env_remove("TEST_DATABASE_URL"),
        };
        println!("migration-schema: {label}…");
        let status =
            command.status().map_err(|error| format!("cannot run `{cargo} test`: {error}"))?;
        let replaced = replace_new_files(&root.join(DIRECTORY))?;
        if !status.success() && replaced == 0 {
            return Err(format!("the test failed on {label} without a new snapshot (see above)"));
        }
        println!("migration-schema: {label}: {replaced} file(s) rewritten");
    }
    Ok(())
}

// Đổi `x.txt.new` thành `x.txt`; số file đã đổi.
fn replace_new_files(directory: &Path) -> Result<usize, String> {
    let entries = std::fs::read_dir(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let mut replaced = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        if let Some(target) = name.strip_suffix(".new") {
            std::fs::rename(&path, directory.join(target))
                .map_err(|error| format!("{}: {error}", path.display()))?;
            replaced += 1;
        }
    }
    Ok(replaced)
}
