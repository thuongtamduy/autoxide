//! Lệnh `autoxide copy`: chép dữ liệu của mọi module từ database của máy chủ này
//! (`DATABASE_URL`) sang một database khác, trống — SQLite sang PostgreSQL hay ngược
//! lại.

use std::io::BufRead;
use std::process::ExitCode;

use autoxide_host::transfer::{copy_modules, unowned_tables};
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};

use super::{report_failure, report_invalid_configuration, run_with_observability};
use crate::settings::{self, Settings};

#[derive(Debug, Clone, clap::Args)]
#[group(required = true, multiple = false)]
pub struct Arguments {
    /// URL of the target database, like `DATABASE_URL`. Visible to other users of
    /// this machine in the process list: prefer `--to-stdin` when it has a password.
    #[arg(long, value_name = "URL")]
    to: Option<String>,
    /// Read the target URL from the first line of standard input:
    /// `printf '%s' "$TARGET_URL" | autoxide copy --to-stdin`.
    #[arg(long)]
    to_stdin: bool,
}

pub fn run(arguments: &Arguments) -> ExitCode {
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let url = match (&arguments.to, arguments.to_stdin) {
        (Some(url), _) => url.trim().to_owned(),
        (None, _) => {
            let mut line = String::new();
            if let Err(error) = std::io::stdin().lock().read_line(&mut line) {
                return report_failure(&format!("cannot read the target URL: {error}"));
            }
            line.trim().to_owned()
        }
    };
    // Kiểm URL đích như `DATABASE_URL`, trước khi kết nối gì.
    let source = ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
    let mut reader = ConfigReader::new(&source);
    let target = DatabaseConfig::read(&mut reader);
    let target = match reader.finish(target) {
        Ok((target, _)) => target,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    match run_with_observability(&config, copy(settings, target)) {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => report_failure(&error),
    }
}

pub(crate) async fn copy(settings: Settings, mut target: DatabaseConfig) -> Result<String, String> {
    // Lệnh chép một lượt: pool cỡ lệnh ở cả hai đầu (như backup / restore), không chiếm chỗ của máy chủ đang chạy.
    let settings = super::command_pools(settings);
    target.write_connections = target.write_connections.min(super::COMMAND_CONNECTIONS);
    target.read_connections = target.read_connections.min(super::COMMAND_CONNECTIONS);
    let migrator = settings.modules.migrator().map_err(|error| error.to_string())?;
    let source = Database::connect(&settings.config.database).await.map_err(|e| e.to_string())?;
    let pending = migrator.pending(&source).await.map_err(|error| error.to_string())?;
    if !pending.is_empty() {
        let _ = source.close().await;
        return Err(format!(
            "the source database has {} migration(s) not applied; run `{program} migrate up` \
             first so both databases get the same schema",
            pending.len(),
            program = autoxide_kernel::program::name()
        ));
    }
    // Module tắt có bảng ở nguồn (chế độ "nghỉ"): bảng của nó đi theo bản chép, không bỏ lại dữ liệu.
    let dormant = match settings.modules.dormant_installed(&source).await {
        Ok(dormant) => dormant,
        Err(error) => {
            let _ = source.close().await;
            return Err(format!("source database: {error}"));
        }
    };
    // Bảng có dữ liệu mà không module nào của chương trình này sở hữu: đích không có schema cho nó (không có
    // migration), nên không chép được. Nguồn vẫn còn nguyên, nên không chặn — nhưng nói rõ bảng nào ở lại. Đọc TRƯỚC
    // khi đích được migrate: lỗi ở đây không để lại đích đã migrate dở.
    let mut owners = settings.modules.names();
    owners.extend(dormant.iter().copied());
    let unowned = match unowned_tables(&source, &owners).await {
        Ok(unowned) => unowned,
        Err(error) => {
            let _ = source.close().await;
            return Err(format!("source database: {error}"));
        }
    };
    let target = match Database::connect(&target).await {
        Ok(target) => target,
        Err(error) => {
            let _ = source.close().await;
            return Err(format!("target database: {error}"));
        }
    };
    let result = async {
        // Chỉ chép vào database mới: dữ liệu module ở đích sẽ bị thay.
        let applied = migrator.status(&target).await.map_err(|error| error.to_string())?;
        if applied.iter().any(|state| state.applied) {
            return Err("the target database already has Autoxide tables; copy into a new, \
                        empty database"
                .to_owned());
        }
        // Đích nhận cùng schema với nguồn: mọi migration của mọi module, cả module tắt mà nguồn có bảng.
        let with_dormant =
            settings.modules.migrator_with(&dormant).map_err(|error| error.to_string())?;
        with_dormant.up(&target).await.map_err(|error| error.to_string())?;
        match copy_modules(&source, &target, &owners).await {
            Ok(copied) => Ok(copied),
            // Lỗi sau khi đích đã migrate: đưa đích về trống (gỡ mọi migration), để chạy lại lệnh là đủ — không kẹt
            // ở "already has Autoxide tables".
            Err(error) => Err(
                match autoxide_host::migration::rollback(&with_dormant, &target, &|_, _| false).await {
                    Ok(_) => format!(
                        "{error}. The target database was emptied again; fix the cause and run the command again"
                    ),
                    Err(undo) => format!(
                        "{error}. Emptying the target database again failed too ({undo}): drop and recreate it, \
                         then run the command again"
                    ),
                },
            ),
        }
    }
    .await;
    let _ = source.close().await;
    let _ = target.close().await;
    let copied = result?;
    let total: u64 = copied.iter().map(|table| table.rows).sum();
    let mut report = String::new();
    for table in &copied {
        report.push_str(&format!("{:>10}  {}\n", table.rows, table.table));
    }
    report.push_str(&format!("Copied {total} rows in {} tables.\n", copied.len()));
    if !unowned.is_empty() {
        let listed: Vec<String> =
            unowned.iter().map(|table| format!("{} ({} rows)", table.table, table.rows)).collect();
        report.push_str(&format!(
            "WARNING: these tables belong to no module of this program and were NOT copied (they stay in the \
             source): {}.\n",
            listed.join(", ")
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_testkit::TestDatabase;

    fn settings(url: &str) -> Settings {
        settings::read(&ConfigSource::from_pairs([("DATABASE_URL", url)])).unwrap()
    }

    /// Chép hỏng SAU khi đích đã được migrate (nguồn thiếu một bảng): đích được đưa về trống, nên chạy lại lệnh sau
    /// khi sửa nguồn là được — không kẹt ở "already has Autoxide tables".
    #[tokio::test]
    async fn chep_hong_giua_chung_dua_dich_ve_trong() {
        TestDatabase::run(async |test| {
            let source = settings(test.url());
            let migrator = source.modules.migrator().unwrap();
            autoxide_testkit::prepare_from_template(&source.config.database, &migrator).await;
            let database = Database::connect(&source.config.database).await.unwrap();
            migrator.up(&database).await.unwrap();
            let backend = sea_orm::ConnectionTrait::get_database_backend(database.write());
            let drop =
                autoxide_kernel::database::statement(backend, "DROP TABLE kernel_user_flags", []);
            sea_orm::ConnectionTrait::execute_raw(database.write(), drop).await.unwrap();
            database.close().await.unwrap();

            let target_url = test.extra_database().await.unwrap();
            let target = settings(&target_url).config.database;
            let failed = copy(settings(test.url()), target.clone()).await.unwrap_err();
            assert!(failed.contains("was emptied again"), "{failed}");
            let target_database = Database::connect(&target).await.unwrap();
            let states = migrator.status(&target_database).await.unwrap();
            target_database.close().await.unwrap();
            assert!(states.iter().all(|state| !state.applied), "the target must be empty again");
        })
        .await
        .unwrap();
    }
}
