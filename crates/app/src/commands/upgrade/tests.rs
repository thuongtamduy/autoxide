//! `autoxide upgrade` trên cả SQLite và Postgres.

use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait as _;

use super::*;
use crate::commands::EXIT_FAILURE;

// Các ca lỗi tìm thấy khi rà lệnh `upgrade`: `--backup recent`, bảng tương thích, chạy lại sau khi hỏng.
mod review;
mod sqlite_file;

fn settings(database_url: &str, dir: &std::path::Path) -> Settings {
    let files = dir.join("files").display().to_string();
    let mail = dir.join("mail").display().to_string();
    let source = ConfigSource::from_pairs([
        ("DATABASE_URL", database_url),
        ("AUTOXIDE_FILES_DIR", files.as_str()),
        ("AUTOXIDE_MAIL_FILE_DIR", mail.as_str()),
    ]);
    crate::settings::read(&source).unwrap()
}

async fn upgrade(test: &TestDatabase, dir: &std::path::Path, arguments: &Arguments) -> Report {
    let url = test.url().to_owned();
    let reload_dir = dir.to_path_buf();
    execute(arguments, settings(&url, dir), move || Ok(settings(&url, &reload_dir))).await.unwrap()
}

fn scratch(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("autoxide-upgrade-{name}-{}", uuid::Uuid::now_v7()))
}

/// Cài mới: không có gì để sao lưu, áp dụng mọi migration; lần sau không còn gì làm.
#[tokio::test]
async fn cai_moi_roi_chay_lai() {
    TestDatabase::run(async |test| {
        let dir = scratch("fresh");
        let arguments = Arguments::default();
        let report = upgrade(test, &dir, &arguments).await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        assert_eq!(report.from, None);
        assert_eq!(report.backup, None, "cài mới không sao lưu");
        assert!(report.applied >= 11, "{report:?}");
        assert!(report.rollback.is_empty());

        let again = upgrade(test, &dir, &arguments).await;
        assert_eq!(again.outcome, Outcome::UpToDate, "{again:?}");
        assert_eq!(again.from.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Database cũ hơn binary: `--dry-run` không đổi gì; chạy thật thì sao lưu trước (kho file đi kèm), nâng, ghi đường
/// quay về; JSON có đủ trường.
#[tokio::test]
async fn nang_tu_ban_cu_co_sao_luu() {
    TestDatabase::run(async |test| {
        let dir = scratch("older");
        let setup = settings(test.url(), &dir);
        autoxide_testkit::prepare_from_template(
            &setup.config.database,
            &setup.modules.migrator().unwrap(),
        )
        .await;
        let database = Database::connect(&setup.config.database).await.unwrap();
        let migrator = setup.modules.migrator().unwrap();
        migrator.up(&database).await.unwrap();
        // Lùi bước mới nhất của `audit` (upgrade dữ liệu `u0001`): như database của một bản trước.
        migrator.down(&database, "audit", 1).await.unwrap();
        database.close().await.unwrap();

        let planned =
            upgrade(test, &dir, &Arguments { dry_run: true, ..Arguments::default() }).await;
        assert_eq!(planned.outcome, Outcome::Planned, "{planned:?}");
        assert_eq!(planned.pending, 1);
        assert_eq!(planned.backup, None);
        let again = upgrade(test, &dir, &Arguments { dry_run: true, ..Arguments::default() }).await;
        assert_eq!(again.pending, 1, "dry run không đổi gì");

        let backup = dir.join("backup");
        let report = upgrade(
            test,
            &dir,
            &Arguments { backup_dir: Some(backup.clone()), ..Arguments::default() },
        )
        .await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        assert_eq!(report.applied, 1);
        assert!(backup.join("backup.json").is_file(), "đã sao lưu trước khi migrate");
        assert_eq!(report.backup.as_deref(), Some(backup.display().to_string().as_str()));
        assert!(report.rollback.iter().any(|step| step.contains("autoxide restore")));
        if let Some(from) = &report.from {
            assert!(report.rollback[0].contains(&format!("rollback --to {from}")), "{report:?}");
        }
        let json = serde_json::to_value(&report).unwrap();
        for field in [
            "outcome",
            "from",
            "to",
            "pending",
            "applied",
            "backup",
            "recent_backup",
            "doctor_failed",
            "rollback",
        ] {
            assert!(json.get(field).is_some(), "{field} in {json}");
        }
        assert_eq!(json["outcome"], "done");
        assert!(render(&report).contains("To go back:"));
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Database được bản mới hơn migrate: từ chối, không đổi gì, báo `kernel.database_newer`.
#[tokio::test]
async fn tu_choi_database_moi_hon() {
    TestDatabase::run(async |test| {
        let dir = scratch("newer");
        let setup = settings(test.url(), &dir);
        autoxide_testkit::prepare_from_template(
            &setup.config.database,
            &setup.modules.migrator().unwrap(),
        )
        .await;
        let database = Database::connect(&setup.config.database).await.unwrap();
        setup.modules.migrator().unwrap().up(&database).await.unwrap();
        let write = database.write();
        write
            .execute_raw(autoxide_kernel::database::statement(
                write.get_database_backend(),
                "INSERT INTO kernel_migrations (version, applied_at) VALUES ('m9999_from_the_future', 0)",
                [],
            ))
            .await
            .unwrap();
        database.close().await.unwrap();

        let report = upgrade(test, &dir, &Arguments::default()).await;
        assert_eq!(report.outcome, Outcome::Refused, "{report:?}");
        let message = report.message.clone().unwrap_or_default();
        assert!(message.contains("m9999_from_the_future"), "{message}");
        assert!(message.contains("newer Autoxide"), "{message}");
        assert!(!dir.join("backups").exists());
        assert!(render(&report).starts_with("Upgrade refused, nothing was changed"));
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Sao lưu hỏng (thư mục không trống): từ chối, không migrate gì.
#[tokio::test]
async fn sao_luu_hong_thi_khong_migrate() {
    TestDatabase::run(async |test| {
        let dir = scratch("backup-fails");
        let setup = settings(test.url(), &dir);
        autoxide_testkit::prepare_from_template(
            &setup.config.database,
            &setup.modules.migrator().unwrap(),
        )
        .await;
        let database = Database::connect(&setup.config.database).await.unwrap();
        let migrator = setup.modules.migrator().unwrap();
        migrator.up(&database).await.unwrap();
        migrator.down(&database, "audit", 1).await.unwrap();
        database.close().await.unwrap();
        let backup = dir.join("taken");
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("something"), "x").unwrap();

        let report =
            upgrade(test, &dir, &Arguments { backup_dir: Some(backup), ..Arguments::default() })
                .await;
        assert_eq!(report.outcome, Outcome::Refused, "{report:?}");
        assert!(report.message.as_deref().unwrap_or_default().contains("nothing was migrated"));
        let again = upgrade(test, &dir, &Arguments { dry_run: true, ..Arguments::default() }).await;
        assert_eq!(again.pending, 1, "chưa migrate gì");
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Khoá migration mất trong lúc sao lưu (Postgres: kết nối giữ khoá bị cắt — proxy, failover): `upgrade` thấy trước khi
/// migrate và dừng, không migrate chồng với một máy chủ vừa lấy được khoá. SQLite: khoá là khoá file, không
/// mất kiểu đó — nâng bình thường.
#[tokio::test]
async fn khoa_mat_luc_sao_luu_thi_khong_migrate() {
    TestDatabase::run(async |test| {
        let dir = scratch("lock-lost");
        let setup = settings(test.url(), &dir);
        autoxide_testkit::prepare_from_template(
            &setup.config.database,
            &setup.modules.migrator().unwrap(),
        )
        .await;
        let database = Database::connect(&setup.config.database).await.unwrap();
        let migrator = setup.modules.migrator().unwrap();
        migrator.up(&database).await.unwrap();
        migrator.down(&database, "audit", 1).await.unwrap();
        let postgres = database.write().get_database_backend() == sea_orm::DatabaseBackend::Postgres;
        database.close().await.unwrap();

        let url = test.url().to_owned();
        let reload_dir = dir.clone();
        let backup = dir.join("backup");
        let arguments = Arguments { backup_dir: Some(backup), ..Arguments::default() };
        // `reload` chạy ngay trước khi sao lưu: lúc đó cắt kết nối đang giữ khoá advisory của database này.
        let report = execute(&arguments, settings(&url, &dir), || {
            if postgres {
                let url = url.clone();
                std::thread::spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    runtime.block_on(async {
                        let connection = sea_orm::Database::connect(&url).await.unwrap();
                        let kill = "SELECT pg_terminate_backend(pid) FROM pg_locks WHERE locktype = 'advisory' \
                                    AND pid <> pg_backend_pid() AND database = \
                                    (SELECT oid FROM pg_database WHERE datname = current_database())";
                        let statement = autoxide_kernel::database::statement(
                            sea_orm::DatabaseBackend::Postgres,
                            kill,
                            [],
                        );
                        connection.execute_raw(statement).await.unwrap();
                        connection.close().await.unwrap();
                    });
                })
                .join()
                .unwrap();
            }
            Ok(settings(&url, &reload_dir))
        })
        .await
        .unwrap();
        if postgres {
            assert_eq!(report.outcome, Outcome::Refused, "{report:?}");
            let message = report.message.clone().unwrap_or_default();
            assert!(message.contains("lock was lost"), "{message}");
            let again =
                upgrade(test, &dir, &Arguments { dry_run: true, ..Arguments::default() }).await;
            assert_eq!(again.pending, 1, "chưa migrate gì");
        } else {
            assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

#[test]
fn bao_cao_khong_chua_dia_chi_database() {
    assert_eq!(clean("module `x`: deliberate"), "module `x`: deliberate");
    for leaking in [
        "cannot connect to `postgres://u:***@db.internal:5432/t7`",
        "cannot connect: host=db password=secret",
        "cannot connect: host=db port=5432 dbname=t7",
    ] {
        let told = clean(leaking);
        assert!(!told.contains("host=") && !told.contains("db.internal"), "{told}");
    }
    // Chữ "password" trong tên cột không phải chuỗi kết nối: báo nguyên văn.
    let column = "module `auth`: cannot apply migrations: column `password_hash` already exists";
    assert_eq!(clean(column), column);
}

#[test]
fn ma_thoat() {
    let code = |outcome| Report::new(outcome, None).exit_code();
    assert_eq!(code(Outcome::Done), ExitCode::SUCCESS);
    assert_eq!(code(Outcome::UpToDate), ExitCode::SUCCESS);
    assert_eq!(code(Outcome::Planned), ExitCode::SUCCESS);
    assert_eq!(code(Outcome::Failed), ExitCode::from(EXIT_FAILURE));
    assert_eq!(code(Outcome::Refused), ExitCode::from(EXIT_FAILURE));
}

/// Lệnh dùng pool cỡ lệnh: không quá 2 kết nối ghi / 2 đọc, kể cả khi cấu hình nêu nhiều hơn; ít hơn thì
/// giữ nguyên.
#[test]
fn pool_co_lenh() {
    let dir = scratch("pools");
    let url = format!("sqlite://{}", dir.join("db.sqlite").display());
    let mut big = settings(&url, &dir);
    big.config.database.read_connections = 10;
    big.config.database.write_connections = 1;
    let small = super::super::command_pools(big);
    assert_eq!(small.config.database.read_connections, super::super::COMMAND_CONNECTIONS);
    assert_eq!(small.config.database.write_connections, 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn thu_muc_sao_luu_mac_dinh() {
    let dir = default_backup_dir(Some("0.19.0"));
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    assert!(dir.starts_with("backups"));
    assert!(
        name.starts_with(&format!("upgrade-0.19.0-to-{}-", env!("CARGO_PKG_VERSION"))),
        "{name}"
    );
    assert!(name.len() > "upgrade-0.19.0-to-0.20.0-".len() + 8, "{name}");
}

/// Module chỉ có trong test: `m0002` hỏng khi database có bảng `trap_block` — để thử nhánh database hỏng giữa chừng.
mod trap {
    use autoxide_kernel::config::DatabaseBackend;
    use autoxide_kernel::db::MigrationDb;
    use autoxide_kernel::error::Error;
    use autoxide_kernel::migration::prelude::*;
    use autoxide_kernel::module::{Manifest, Module};
    use autoxide_kernel::unstable::db::SqlQueries as _;

    struct CreateItems;

    impl Migration for CreateItems {
        fn name(&self) -> &'static str {
            "m0001_create_items"
        }

        fn up(&self, plan: &mut Plan) {
            plan.create_table(Table::new("trap_items").column(schema::pk_uuid("id")));
        }

        fn down(&self, plan: &mut Plan) {
            plan.drop_table("trap_items");
        }
    }

    struct Extend;

    impl Migration for Extend {
        fn name(&self) -> &'static str {
            "m0002_extend"
        }

        fn up(&self, plan: &mut Plan) {
            plan.data(FailWhenBlocked);
            plan.create_table(Table::new("trap_more").column(schema::pk_uuid("id")));
        }

        fn down(&self, plan: &mut Plan) {
            plan.drop_table("trap_more");
        }
    }

    /// Hỏng (cả migration lùi lại) khi database có bảng `trap_block`.
    struct FailWhenBlocked;

    #[async_trait::async_trait]
    impl DataStep for FailWhenBlocked {
        async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
            let sql = match db.backend() {
                DatabaseBackend::Postgres => {
                    "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = CURRENT_SCHEMA() \
                     AND table_name = 'trap_block'"
                }
                DatabaseBackend::Sqlite => {
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'trap_block'"
                }
            };
            let found = db.sql(sql).all::<(i64,)>().await?.first().map_or(0, |(count,)| *count);
            if found > 0 {
                return Err(Error::internal("deliberate failure"));
            }
            Ok(())
        }
    }

    fn migrations() -> Vec<Box<dyn Migration>> {
        vec![Box::new(CreateItems), Box::new(Extend)]
    }

    pub(super) struct Trap;

    impl Module for Trap {
        fn manifest(&self) -> Manifest {
            Manifest::new("trap", "Test module whose second migration can be made to fail.")
                .migrations(migrations)
        }
    }
}

fn trap_settings(database_url: &str, dir: &std::path::Path, mode: &str) -> Settings {
    let files = dir.join("files").display().to_string();
    let mail = dir.join("mail").display().to_string();
    let source = ConfigSource::from_pairs([
        ("DATABASE_URL", database_url),
        ("AUTOXIDE_FILES_DIR", files.as_str()),
        ("AUTOXIDE_MAIL_FILE_DIR", mail.as_str()),
        ("AUTOXIDE_TENANCY_MODE", mode),
        // Bắt buộc ở chế độ `multi`; chỉ cho test.
        (
            "AUTOXIDE_SECRET_KEY",
            "dGVzdC1vbmx5LXNlY3JldC1rZXktZm9yLXVwZ3JhZGUtdGVzdHMtMDEyMzQ1Njc4OQ",
        ),
    ]);
    crate::settings::read_with(&source, vec![Box::new(trap::Trap)]).unwrap()
}

/// `upgrade` với module `trap`, ở chế độ `mode`.
async fn trap_upgrade(
    test: &TestDatabase,
    dir: &std::path::Path,
    arguments: &Arguments,
    mode: &'static str,
) -> Report {
    let url = test.url().to_owned();
    let reload_dir = dir.to_path_buf();
    execute(arguments, trap_settings(&url, dir, mode), move || {
        Ok(trap_settings(&url, &reload_dir, mode))
    })
    .await
    .unwrap()
}

/// Đưa `database` về "bản trước": gỡ `trap/m0002`, và (nếu `block`) đặt bẫy để lần nâng sau hỏng.
async fn prepare_trap(
    database: &Database,
    migrator: &autoxide_kernel::unstable::migration::Migrator,
    block: bool,
) {
    migrator.up(database).await.unwrap();
    migrator.down(database, "trap", 1).await.unwrap();
    if block {
        let write = database.write();
        write
            .execute_raw(autoxide_kernel::database::statement(
                write.get_database_backend(),
                "CREATE TABLE trap_block (id INTEGER)",
                [],
            ))
            .await
            .unwrap();
    }
}

/// Database hỏng giữa chừng: `failed`, mã thoát 1, lời báo nguyên văn (không bị che), vẫn có đường lui — kể cả
/// khi chạy với `--no-backup`.
#[tokio::test]
async fn migration_hong() {
    TestDatabase::run(async |test| {
        let dir = scratch("fails");
        let setup = trap_settings(test.url(), &dir, "single");
        let database = Database::connect(&setup.config.database).await.unwrap();
        prepare_trap(&database, &setup.modules.migrator().unwrap(), true).await;
        database.close().await.unwrap();

        let arguments = Arguments { no_backup: true, ..Arguments::default() };
        let report = trap_upgrade(test, &dir, &arguments, "single").await;
        assert_eq!(report.outcome, Outcome::Failed, "{report:?}");
        assert_eq!(report.exit_code(), ExitCode::from(EXIT_FAILURE));
        let message = report.message.clone().unwrap_or_default();
        assert!(message.contains("deliberate failure"), "{message}");
        assert!(
            report.rollback.iter().any(|step| step.contains("No backup was taken")),
            "{report:?}"
        );
        assert!(render(&report).contains("could not be upgraded"));
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Chế độ nhiều khách: mọi khách ở một database — một lần sao lưu, một lần nâng; khách và danh tính của họ còn nguyên.
#[tokio::test]
async fn nang_o_che_do_nhieu_khach() {
    use autoxide_kernel::event::Actor;
    use autoxide_kernel::unstable::tenancy::{NewTenant, TenantAdmin};

    TestDatabase::run(async |test| {
        let dir = scratch("multi");
        let no_backup = Arguments { no_backup: true, ..Arguments::default() };
        let first = trap_upgrade(test, &dir, &no_backup, "multi").await;
        assert_eq!(first.outcome, Outcome::Done, "{first:?}");
        let started = || {
            crate::runtime::start(
                trap_settings(test.url(), &dir, "multi"),
                crate::runtime::Migrations::RequireApplied,
            )
        };
        let runtime = started().await.unwrap();
        let admin = runtime.modules.api::<TenantAdmin>().unwrap();
        let mut created = Vec::new();
        for slug in ["north", "south"] {
            let new = NewTenant::new(slug, slug);
            created.push(admin.create(Actor::system(), new).await.unwrap().id);
        }
        drop(admin);
        runtime.close().await.unwrap();
        let setup = trap_settings(test.url(), &dir, "multi");
        let database = Database::connect(&setup.config.database).await.unwrap();
        prepare_trap(&database, &setup.modules.migrator().unwrap(), false).await;
        database.close().await.unwrap();

        let backup = dir.join("backup");
        let arguments = Arguments { backup_dir: Some(backup.clone()), ..Arguments::default() };
        let report = trap_upgrade(test, &dir, &arguments, "multi").await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        assert_eq!((report.pending, report.applied), (1, 1), "{report:?}");
        assert!(backup.join("backup.json").is_file());

        let runtime = started().await.unwrap();
        let admin = runtime.modules.api::<TenantAdmin>().unwrap();
        for (slug, id) in ["north", "south"].into_iter().zip(created) {
            assert_eq!(admin.get(slug).await.unwrap().id, id);
        }
        drop(admin);
        runtime.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}
