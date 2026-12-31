//! Lệnh `autoxide migrate`: xem, áp dụng và gỡ migration của các module.

use std::process::ExitCode;

use autoxide_host::migration::MigrationLock;
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::migration::{MigrationState, Migrator};

use super::{report_failure, report_invalid_configuration, run_with_observability};
use crate::settings;
use crate::startup::LOCK_WAIT;

#[derive(Debug, clap::Args)]
pub struct Arguments {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum Action {
    /// List every migration of every module and whether it has been applied.
    Status,
    /// Apply every migration that has not been applied yet, for all modules. Safe to run again after a failure (what is
    /// applied is skipped).
    Up,
    /// Print every migration of this program, `<module>/<name>` one per line, in the order `up`
    /// applies them. Needs no database (`cargo xtask migration-releases record` reads it).
    Manifest,
    /// Revert the most recent migrations of one module.
    Down {
        /// Name of the module whose migrations to revert.
        module: String,
        /// How many steps to revert, newest first. Every step of the module counts as one: its migrations, its
        /// data upgrades and the kernel's upgrades of its helper tables (`h…`, listed by `status`).
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        steps: u32,
    },
}

pub fn run(arguments: &Arguments) -> ExitCode {
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let action = arguments.action.clone();
    // `manifest` không cần database: in ngay.
    if let Action::Manifest = action {
        return match settings.modules.migrator() {
            Ok(migrator) => {
                print!("{}", migrator.names().join("\n") + "\n");
                ExitCode::SUCCESS
            }
            Err(error) => report_failure(&error.to_string()),
        };
    }
    let config = settings.config.clone();
    let outcome = run_with_observability(&config, async move {
        let migrator = settings.modules.migrator().map_err(|error| error.to_string())?;
        let lock = if changes_schema(&action) {
            Some(
                MigrationLock::acquire(&settings.config.database, LOCK_WAIT)
                    .await
                    .map_err(|error| error.to_string())?,
            )
        } else {
            None
        };
        let database = Database::connect(&settings.config.database)
            .await
            .map_err(|error| error.to_string())?;
        let output = execute(&action, &migrator, &database).await;
        // Đóng kết nối cả khi lệnh hỏng; lỗi của lệnh quan trọng hơn lỗi lúc đóng.
        let closed = database.close().await.map_err(|error| format!("database: {error}"));
        if let Some(lock) = lock
            && let Err(error) = lock.release().await
        {
            tracing::warn!(error = %error, "cannot release the migration lock");
        }
        let output = output?;
        closed?;
        Ok(output)
    });
    match outcome {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => report_failure(&error),
    }
}

/// Hành động đổi schema (`up`, `down`) lấy khoá migration: máy chủ đang tự migrate lúc khởi động (hay một lệnh migrate
/// khác) thì chờ nó xong, không chạy chồng — `down` chen giữa một lượt `up` gỡ bảng mà bên kia đang tạo hay nâng dữ liệu.
fn changes_schema(action: &Action) -> bool {
    matches!(action, Action::Up | Action::Down { .. })
}

/// Chạy một hành động và trả về nội dung in ra cho người dùng.
async fn execute(
    action: &Action,
    migrator: &Migrator,
    database: &Database,
) -> Result<String, String> {
    match action {
        Action::Status => {
            let states = migrator.status(database).await.map_err(|error| error.to_string())?;
            Ok(render_status(&states))
        }
        Action::Up => {
            let applied = migrator.up(database).await.map_err(|error| error.to_string())?;
            Ok(render_changes(&applied, "Applied", "Nothing to apply: the database is up to date."))
        }
        Action::Down { module, steps } => {
            let reverted =
                migrator.down(database, module, *steps).await.map_err(|error| error.to_string())?;
            let mut output = render_changes(
                &reverted,
                "Reverted",
                &format!("Nothing to revert: module `{module}` has no applied migrations."),
            );
            // Gỡ quá bản phát hành ngay trước thì `up` của chương trình này không áp lại được: nói ngay, không đợi lần `up`.
            if !reverted.is_empty()
                && let Err(error) = migrator.check(database).await
            {
                // Có `source`: database hỏng nên không kiểm được, chưa biết `up` có từ chối hay không.
                let found = if std::error::Error::source(&error).is_none() {
                    "`migrate up` of this program would refuse this database"
                } else {
                    "could not check whether `migrate up` of this program would accept this database"
                };
                output.push_str(&format!("Warning: {found}: {error}\n"));
            }
            Ok(output)
        }
        Action::Manifest => Ok(migrator.names().join("\n") + "\n"),
    }
}

fn render_status(states: &[MigrationState]) -> String {
    if states.is_empty() {
        return "No migrations: no module declares any.\n".to_owned();
    }
    // Canh cột theo tên dài nhất để bảng dễ đọc.
    let module_width = states.iter().map(|state| state.module.len()).max().unwrap_or(0);
    let name_width = states.iter().map(|state| state.name.len()).max().unwrap_or(0);
    let mut output = String::new();
    for state in states {
        let status = if state.applied { "applied" } else { "pending" };
        output.push_str(&format!(
            "{:module_width$}  {:name_width$}  {status}\n",
            state.module, state.name
        ));
    }
    let pending = states.iter().filter(|state| !state.applied).count();
    output.push_str(&format!("\n{} applied, {pending} pending\n", states.len() - pending));
    output
}

/// Nhiều hơn chừng này migration thì tóm tắt theo module.
const SUMMARY_ABOVE: usize = 20;

fn render_changes(changed: &[MigrationState], verb: &str, nothing: &str) -> String {
    let lines: Vec<(&str, &str)> =
        changed.iter().map(|state| (state.module, state.name.as_str())).collect();
    render_lines(&lines, verb, nothing)
}

/// `(module, tên migration)` đã áp dụng hay đã gỡ, thành chữ cho người đọc.
fn render_lines(changed: &[(&str, &str)], verb: &str, nothing: &str) -> String {
    if changed.is_empty() {
        return format!("{nothing}\n");
    }
    let noun = if changed.len() == 1 { "migration" } else { "migrations" };
    let mut output = format!("{verb} {} {noun}:\n", changed.len());
    // Lần đầu có hàng trăm migration: mỗi module một dòng thay vì từng cái (`autoxide migrate status` liệt kê hết).
    if changed.len() > SUMMARY_ABOVE {
        let mut per_module: std::collections::BTreeMap<&str, usize> = Default::default();
        for (module, _) in changed {
            *per_module.entry(module).or_default() += 1;
        }
        for (module, count) in per_module {
            output.push_str(&format!("  {module}: {count}\n"));
        }
        output.push_str(&format!(
            "List each one with `{program} migrate status`.\n",
            program = autoxide_kernel::program::name()
        ));
        return output;
    }
    for (module, name) in changed {
        output.push_str(&format!("  {module}/{name}\n"));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;

    use autoxide_kernel::db::MigrationDb;
    use autoxide_kernel::error::Error;
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::migration::prelude::*;
    use autoxide_testkit::TestDatabase;

    #[test]
    fn nhieu_migration_thi_tom_tat_theo_module() {
        let names: Vec<String> = (0..30).map(|n| format!("m{n:04}")).collect();
        let lines: Vec<(&str, &str)> = names
            .iter()
            .enumerate()
            .map(|(i, name)| (if i < 20 { "auth" } else { "files" }, name.as_str()))
            .collect();
        let text = render_lines(&lines, "Applied", "none");
        assert!(text.starts_with("Applied 30 migrations:\n"), "{text}");
        assert!(text.contains("  auth: 20\n") && text.contains("  files: 10\n"), "{text}");
        assert!(!text.contains("m0001"), "{text}");
        let few = render_lines(&lines[..2], "Applied", "none");
        assert!(few.contains("  auth/m0000\n"), "{few}");
    }

    /// `down` lấy khoá migration như `up` (không chạy chồng với một lượt `up`), `status` thì không.
    #[test]
    fn down_cung_lay_khoa_migration() {
        let down = Action::Down { module: "notes".to_owned(), steps: 1 };
        assert!(changes_schema(&down));
        assert!(changes_schema(&Action::Up));
        assert!(!changes_schema(&Action::Status));
    }

    #[test]
    fn steps_bang_khong_bi_tu_choi() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            arguments: Arguments,
        }
        assert!(Cli::try_parse_from(["x", "down", "notes", "--steps", "0"]).is_err());
        assert!(Cli::try_parse_from(["x", "down", "notes", "--steps", "2"]).is_ok());
    }

    struct CreateTable {
        name: &'static str,
        table: &'static str,
    }

    impl Migration for CreateTable {
        fn name(&self) -> &'static str {
            self.name
        }

        fn up(&self, plan: &mut Plan) {
            plan.create_table(Table::new(self.table).column(schema::pk_uuid("id")));
        }

        fn down(&self, plan: &mut Plan) {
            plan.drop_table(self.table);
        }
    }

    fn notes() -> Vec<Box<dyn Migration>> {
        vec![
            Box::new(CreateTable { name: "m0001_create_note", table: "notes_note" }),
            Box::new(CreateTable { name: "m0002_create_draft", table: "notes_draft" }),
        ]
    }

    fn tags() -> Vec<Box<dyn Migration>> {
        vec![Box::new(CreateTable { name: "m0001_create_tag", table: "tags_tag" })]
    }

    fn migrator() -> Migrator {
        Migrator::new(vec![
            ModuleMigrations::new("notes", notes()),
            ModuleMigrations::new("tags", tags()),
        ])
        .unwrap()
    }

    async fn connect(database: &TestDatabase) -> Database {
        let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
        let settings = crate::settings::read(&source).unwrap();
        Database::connect(&settings.config.database).await.unwrap()
    }

    #[tokio::test]
    async fn status_up_down_in_ra_dung_noi_dung() {
        TestDatabase::run(async |database| {
            let db = connect(database).await;
            let migrator = migrator();
            let down = |steps| Action::Down { module: "notes".to_owned(), steps };

            assert_eq!(
                execute(&Action::Status, &migrator, &db).await.unwrap(),
                "notes  m0001_create_note   pending\n\
                 notes  m0002_create_draft  pending\n\
                 tags   m0001_create_tag    pending\n\
                 \n0 applied, 3 pending\n"
            );
            assert_eq!(
                execute(&Action::Up, &migrator, &db).await.unwrap(),
                "Applied 3 migrations:\n  notes/m0001_create_note\n  notes/m0002_create_draft\n  \
                 tags/m0001_create_tag\n"
            );
            assert_eq!(
                execute(&Action::Up, &migrator, &db).await.unwrap(),
                "Nothing to apply: the database is up to date.\n"
            );
            assert_eq!(
                execute(&down(1), &migrator, &db).await.unwrap(),
                "Reverted 1 migration:\n  notes/m0002_create_draft\n"
            );
            assert!(
                execute(&Action::Status, &migrator, &db)
                    .await
                    .unwrap()
                    .ends_with("\n2 applied, 1 pending\n")
            );
            execute(&down(9), &migrator, &db).await.unwrap();
            assert_eq!(
                execute(&down(1), &migrator, &db).await.unwrap(),
                "Nothing to revert: module `notes` has no applied migrations.\n"
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn module_khong_ton_tai_thi_bao_ro() {
        TestDatabase::run(async |database| {
            let db = connect(database).await;
            let action = Action::Down { module: "nope".to_owned(), steps: 1 };

            let error = execute(&action, &migrator(), &db).await.unwrap_err();

            assert_eq!(error, "migration: unknown module `nope`; modules with migrations (turned-off modules included): notes, tags");
        })
        .await
        .unwrap();
    }

    struct Checked;

    impl Migration for Checked {
        fn name(&self) -> &'static str {
            "m0003_checked"
        }

        fn refuse(&self) -> Option<Box<dyn DataStep>> {
            Some(Box::new(Passes))
        }

        fn up(&self, _: &mut Plan) {}

        fn down(&self, _: &mut Plan) {}
    }

    struct Passes;

    #[autoxide_kernel::async_trait]
    impl DataStep for Passes {
        async fn run(&self, _: &MigrationDb<'_>) -> Result<(), Error> {
            Ok(())
        }
    }

    /// Gỡ quá bản phát hành ngay trước (migration có phần kiểm chưa áp, migration trước nó cũng chưa): `down` báo ngay rằng `up`
    /// sẽ từ chối, và lời từ chối của `up` nêu cả trường hợp vừa gỡ bằng `migrate down`, không chỉ "database cũ".
    #[tokio::test]
    async fn go_qua_ban_truoc_thi_bao_truoc_va_noi_ro_cach_di_tiep() {
        TestDatabase::run(async |database| {
            let db = connect(database).await;
            let mut checked = notes();
            checked.push(Box::new(Checked));
            let migrator = Migrator::new(vec![
                ModuleMigrations::new("notes", checked),
                ModuleMigrations::new("tags", tags()),
            ])
            .unwrap();
            let down = |steps| Action::Down { module: "notes".to_owned(), steps };
            execute(&Action::Up, &migrator, &db).await.unwrap();

            let within = execute(&down(1), &migrator, &db).await.unwrap();
            assert!(!within.contains("Warning"), "{within}");
            execute(&Action::Up, &migrator, &db).await.unwrap();

            let beyond = execute(&down(2), &migrator, &db).await.unwrap();
            assert!(beyond.starts_with("Reverted 2 migrations:"), "{beyond}");
            assert!(beyond.contains("Warning: `migrate up` of this program"), "{beyond}");
            let refused = execute(&Action::Up, &migrator, &db).await.unwrap_err();
            for part in ["`migrate down`", "`m0002_create_draft`", "Nothing was changed"] {
                assert!(refused.contains(part), "{refused}");
            }
        })
        .await
        .unwrap();
    }

    /// Phần kiểm của một migration, đổi được giữa bài: cho qua, từ chối, hay hỏng vì database.
    #[derive(Clone, Default)]
    struct Switched(std::sync::Arc<std::sync::atomic::AtomicU8>);

    const REFUSES: u8 = 1;
    const FAILS: u8 = 2;

    impl Migration for Switched {
        fn name(&self) -> &'static str {
            "m0002_switched"
        }

        fn refuse(&self) -> Option<Box<dyn DataStep>> {
            Some(Box::new(self.clone()))
        }

        fn up(&self, _: &mut Plan) {}

        fn down(&self, _: &mut Plan) {}
    }

    #[autoxide_kernel::async_trait]
    impl DataStep for Switched {
        async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            match self.0.load(std::sync::atomic::Ordering::SeqCst) {
                REFUSES => Err(Error::internal("empty the drafts first")),
                FAILS => db.sql("SELECT gone FROM notes_note").execute().await.map(drop),
                _ => Ok(()),
            }
        }
    }

    /// Sau `down`, chỉ lời từ chối thật của `up` mới thành cảnh báo "sẽ từ chối". Không kiểm được (database hỏng giữa chừng) thì
    /// nói đúng lỗi đó, và phần đã gỡ vẫn được báo.
    #[tokio::test]
    async fn khong_kiem_duoc_thi_khong_noi_la_up_se_tu_choi() {
        TestDatabase::run(async |database| {
            let db = connect(database).await;
            let switch = Switched::default();
            let first = CreateTable { name: "m0001_create_note", table: "notes_note" };
            let migrator = Migrator::new(vec![
                ModuleMigrations::new("notes", vec![Box::new(first), Box::new(switch.clone())]),
                ModuleMigrations::new("tags", tags()),
            ])
            .unwrap();
            let set = |to| switch.0.store(to, std::sync::atomic::Ordering::SeqCst);
            let down = Action::Down { module: "notes".to_owned(), steps: 1 };
            let again = async || {
                set(0);
                execute(&Action::Up, &migrator, &db).await.unwrap();
            };

            again().await;
            set(REFUSES);
            let refused = execute(&down, &migrator, &db).await.unwrap();
            for part in ["Reverted 1 migration:", "would refuse this database", "empty the drafts"]
            {
                assert!(refused.contains(part), "{part}: {refused}");
            }

            again().await;
            set(FAILS);
            let broken = execute(&down, &migrator, &db).await.unwrap();
            assert!(broken.starts_with("Reverted 1 migration:"), "{broken}");
            assert!(!broken.contains("would refuse"), "{broken}");
            assert!(broken.contains("could not check") && broken.contains("gone"), "{broken}");

            // Không đọc được bảng lịch sử của một module (tên migration là số, không phải chữ): cũng là không kiểm được.
            again().await;
            for sql in [
                "DROP TABLE tags_migrations",
                "CREATE TABLE tags_migrations (version INTEGER NOT NULL)",
                "INSERT INTO tags_migrations (version) VALUES (7)",
            ] {
                sea_orm::ConnectionTrait::execute_unprepared(db.write(), sql).await.unwrap();
            }
            let unread = execute(&down, &migrator, &db).await.unwrap();
            assert!(unread.starts_with("Reverted 1 migration:"), "{unread}");
            assert!(!unread.contains("would refuse"), "{unread}");
            assert!(unread.contains("cannot read migration status"), "{unread}");
        })
        .await
        .unwrap();
    }

    #[test]
    fn khong_co_migration_nao_thi_noi_ro() {
        assert_eq!(render_status(&[]), "No migrations: no module declares any.\n");
    }
}
