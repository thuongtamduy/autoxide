//! `autoxide rollback --to` trên cả SQLite và Postgres.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{DataUpgrade, ModuleMigrations, UpgradeContext};
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait as _;

/// Module có mọi bước là của bản "mới" trong bảng phiên bản giả: `audit` (tạo bảng, upgrade dữ liệu ký đầu chuỗi và
/// các bước sau). Lùi nó bỏ đầu chuỗi đã ký của khách mặc định: một dòng dữ liệu bị mất, nên lùi thật đòi
/// `--accept-data-loss`.
const NEWER_MODULE: &str = "audit";

/// Mọi bước của `NEWER_MODULE` theo thứ tự chạy, lấy từ migrator (không viết cứng: thêm migration cho `audit` không
/// làm hỏng test).
fn newer_steps(names: &[String]) -> Vec<String> {
    let prefix = format!("{NEWER_MODULE}/");
    names.iter().filter(|name| name.starts_with(&prefix)).cloned().collect()
}

fn arguments(dry_run: bool, accept: bool, yes: bool) -> Arguments {
    Arguments {
        to: "0.0.1".to_owned(),
        dry_run,
        accept_data_loss: accept,
        yes,
        revert_untracked: false,
        lock_timeout_seconds: 2,
        statement_timeout_seconds: 60,
    }
}

/// Bảng phiên bản giả: bản `0.0.1` có mọi tên trong `names` trừ `newer`.
fn releases(names: Vec<String>, newer: &[&str]) -> MigrationReleases {
    let introduced: serde_json::Map<String, serde_json::Value> = names
        .into_iter()
        .map(|name| {
            let first = if newer.contains(&name.as_str()) { "0.0.2" } else { "0.0.1" };
            (name, serde_json::Value::from(first))
        })
        .collect();
    let table = serde_json::json!({"releases": ["0.0.1", "0.0.2"], "introduced": introduced});
    MigrationReleases::parse(&table.to_string())
}

/// Database đủ migration, cùng khoá migration mà lệnh giữ suốt.
struct Setup {
    database: Database,
    lock: MigrationLock,
}

async fn setup(test: &TestDatabase) -> Setup {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let settings = crate::settings::read(&source).unwrap();
    let database = Database::connect(&settings.config.database).await.unwrap();
    settings.modules.migrator().unwrap().up(&database).await.unwrap();
    let lock = MigrationLock::acquire(&settings.config.database, LOCK_WAIT).await.unwrap();
    Setup { database, lock }
}

async fn pending(migrator: &Migrator, database: &Database) -> Vec<String> {
    migrator
        .pending(database)
        .await
        .unwrap()
        .into_iter()
        .map(|state| format!("{}/{}", state.module, state.name))
        .collect()
}

/// Lùi database về bản trước: chạy thử không đổi gì; cột chỉ toàn giá trị mặc định không tính là mất dữ liệu; thiếu
/// `--yes` thì từ chối kèm kế hoạch; chạy thật gỡ đúng migration mới.
#[tokio::test]
async fn lui_database_ve_ban_truoc() {
    TestDatabase::run(async |test| {
        let Setup { database, mut lock } = setup(test).await;
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let settings = crate::settings::read(&source).unwrap();
        let migrator = settings.modules.migrator().unwrap();
        let newer = newer_steps(&migrator.names());
        let newer_refs: Vec<&str> = newer.iter().map(String::as_str).collect();
        let releases = releases(migrator.names(), &newer_refs);
        let context = Context { releases: &releases, migrator: &migrator, database: &database };

        let dry = execute(&arguments(true, false, false), &context, &mut lock).await.unwrap();
        assert_eq!(
            dry.output.matches(&format!("Revert {}\n", newer[0])).count(),
            1,
            "{}",
            dry.output
        );
        assert!(dry.output.contains("Dry run"), "{}", dry.output);
        // Bảng của `audit` còn trống (bảng trống bị bỏ vẫn được liệt kê, với 0 dòng), trừ đầu chuỗi băm của khách mặc
        // định (gieo lúc migrate). Mất nó là mất khả năng kiểm chuỗi, nên lùi thật đòi `--accept-data-loss`.
        let keyed_chain = ["Drops table audit_chain (1 row(s))"];
        assert!(
            dry.output.lines().filter(|line| line.starts_with("Drops")).all(|line| {
                keyed_chain.contains(&line)
                    || (line.starts_with("Drops table") && line.ends_with("(0 row(s))"))
            }),
            "{}",
            dry.output
        );
        for lost in keyed_chain {
            assert_eq!(
                dry.output.matches(&format!("{lost}\n")).count(),
                1,
                "{lost}: {}",
                dry.output
            );
        }
        assert!(migrator.pending(&database).await.unwrap().is_empty(), "chạy thử không đổi gì");

        let refused =
            execute(&arguments(false, false, true), &context, &mut lock).await.err().unwrap();
        assert!(refused.contains("--accept-data-loss"), "{refused}");
        let refused =
            execute(&arguments(false, true, false), &context, &mut lock).await.err().unwrap();
        assert!(refused.contains("--yes"), "{refused}");

        let done = execute(&arguments(false, true, true), &context, &mut lock).await.unwrap();
        assert!(!done.failed && done.output.contains("Rolled back to 0.0.1"), "{}", done.output);
        assert_eq!(pending(&migrator, &database).await, newer);
        let again = execute(&arguments(true, false, false), &context, &mut lock).await.unwrap();
        assert!(again.output.contains("Nothing to roll back"), "{}", again.output);
        lock.release().await.unwrap();
        migrator.up(&database).await.unwrap();
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// `--lock-timeout-seconds 0` bị từ chối ngay khi đọc tham số (trên Postgres 0 là chờ mãi).
#[test]
fn lock_timeout_bang_khong_bi_tu_choi() {
    #[derive(clap::Parser)]
    struct Cli {
        #[command(flatten)]
        arguments: Arguments,
    }
    let parse = |value: &str| {
        <Cli as clap::Parser>::try_parse_from([
            "rollback",
            "--to",
            "0.19.0",
            "--lock-timeout-seconds",
            value,
        ])
    };
    assert!(parse("0").is_err());
    assert_eq!(parse("5").unwrap().arguments.lock_timeout_seconds, 5);
}

/// Lần đầu `down` của data upgrade hỏng (giả lập lỗi giữa chừng), lần sau được.
static FAIL_DOWN: AtomicBool = AtomicBool::new(true);

struct Flaky;

#[async_trait::async_trait]
impl DataUpgrade for Flaky {
    fn name(&self) -> &'static str {
        "u0001_fill"
    }

    fn after(&self) -> &'static str {
        "m0002_create_extra"
    }

    async fn up(&self, _context: &UpgradeContext) -> Result<(), Error> {
        Ok(())
    }

    async fn down(&self, _context: &UpgradeContext) -> Result<(), Error> {
        if FAIL_DOWN.swap(false, Ordering::SeqCst) {
            return Err(Error::internal("deliberate failure"));
        }
        Ok(())
    }
}

struct CreateTable(&'static str, &'static str);

impl Migration for CreateTable {
    fn name(&self) -> &'static str {
        self.0
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new(self.1).column(schema::pk_uuid("id")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(self.1);
    }
}

fn flaky() -> ModuleMigrations {
    ModuleMigrations::new(
        "flaky",
        vec![
            Box::new(CreateTable("m0001_create_base", "flaky_base")),
            Box::new(CreateTable("m0002_create_extra", "flaky_extra")),
        ],
    )
    .with_upgrades(vec![Box::new(Flaky)])
}

/// Hỏng giữa chừng (data upgrade lùi lỗi): báo chưa xong, bước chưa lùi vẫn còn nguyên; chạy lại làm tiếp tới xong. Module không có trong bảng phiên bản (ở đây là mọi module thật) để nguyên, trừ khi có
/// `--revert-untracked`.
#[tokio::test]
async fn hong_giua_chung_roi_chay_lai_duoc() {
    TestDatabase::run(async |test| {
        let Setup { database, mut lock } = setup(test).await;
        let outside = ModuleMigrations::new(
            "outside",
            vec![Box::new(CreateTable("m0001_create_thing", "outside_thing"))],
        );
        let migrator = Migrator::new(vec![flaky(), outside]).unwrap();
        migrator.up(&database).await.unwrap();
        // `outside` (như module ghép từ ngoài) không có trong bảng phiên bản.
        let flaky_names: Vec<String> =
            migrator.names().into_iter().filter(|name| name.starts_with("flaky/")).collect();
        let releases = releases(flaky_names, &["flaky/m0002_create_extra", "flaky/u0001_fill"]);
        let context = Context { releases: &releases, migrator: &migrator, database: &database };
        FAIL_DOWN.store(true, Ordering::SeqCst);

        let dry = execute(&arguments(true, false, false), &context, &mut lock).await.unwrap();
        assert!(dry.output.contains("Revert flaky/u0001_fill (data upgrade)"), "{}", dry.output);
        assert!(
            dry.output.contains("not tracked by the release table, left as is: outside"),
            "{}",
            dry.output
        );
        assert!(!dry.output.contains("Revert outside/"), "{}", dry.output);
        let mut all = arguments(true, false, false);
        all.revert_untracked = true;
        let dry_all = execute(&all, &context, &mut lock).await.unwrap();
        assert!(dry_all.output.contains("Revert outside/m0001_create_thing"), "{}", dry_all.output);

        let first = execute(&arguments(false, false, true), &context, &mut lock).await.unwrap();
        assert!(first.failed, "{}", first.output);
        assert!(first.output.contains("deliberate failure"), "{}", first.output);
        assert!(first.output.contains("NOT finished"), "{}", first.output);
        assert!(!first.output.contains("Rolled back to"), "{}", first.output);
        // Data upgrade lùi trước bảng nó cần: nó hỏng thì bảng vẫn còn.
        assert!(pending(&migrator, &database).await.is_empty(), "chưa bước nào lùi");

        let second = execute(&arguments(false, false, true), &context, &mut lock).await.unwrap();
        assert!(!second.failed, "{}", second.output);
        assert!(second.output.contains("Rolled back to 0.0.1"), "{}", second.output);
        assert_eq!(
            pending(&migrator, &database).await,
            ["flaky/m0002_create_extra", "flaky/u0001_fill"]
        );
        lock.release().await.unwrap();
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// `down` hỏng ngay trong chạy thử (bảng của migration đã bị bỏ tay): lệnh từ chối, không đổi gì.
#[tokio::test]
async fn down_hong_trong_chay_thu_thi_tu_choi_sach() {
    TestDatabase::run(async |test| {
        let Setup { database, mut lock } = setup(test).await;
        let migrator = Migrator::new(vec![flaky()]).unwrap();
        migrator.up(&database).await.unwrap();
        let releases =
            releases(migrator.names(), &["flaky/m0002_create_extra", "flaky/u0001_fill"]);
        let context = Context { releases: &releases, migrator: &migrator, database: &database };
        database.write().execute_unprepared("DROP TABLE flaky_extra").await.unwrap();
        let error =
            execute(&arguments(true, false, false), &context, &mut lock).await.err().unwrap();
        assert!(error.contains("cannot measure"), "{error}");
        // SQLite: bản sao của chạy thử đã bị xoá dù `down` hỏng giữa chừng.
        if let Some(rest) = test.url().strip_prefix("sqlite://") {
            let file = std::path::Path::new(rest.split('?').next().unwrap());
            let left = std::fs::read_dir(file.parent().unwrap())
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".autoxide-rollback-")
                })
                .count();
            assert_eq!(left, 0);
        }
        assert!(pending(&migrator, &database).await.is_empty(), "không đổi gì");
        lock.release().await.unwrap();
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

// Module `sealed`: m0002 bỏ unique index (`down` tạo lại); upgrade `u0001` (sau m0002) làm mọi giá trị trùng nhau, `down`
// trả lại giá trị riêng — như `webhooks/m0007` + `u0001_seal_secrets`: chạy thử không đo được `down` của m0002.
struct SealedTable;

impl Migration for SealedTable {
    fn name(&self) -> &'static str {
        "m0001_create_v"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("sealed_v")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("v", 64)),
        );
        plan.create_index(Index::unique("sealed_v_unique").on("sealed_v", ["v"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("sealed_v");
    }
}

struct Loosen;

impl Migration for Loosen {
    fn name(&self) -> &'static str {
        "m0002_loosen"
    }

    fn up(&self, plan: &mut Plan) {
        plan.drop_index("sealed_v_unique", "sealed_v");
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(Index::unique("sealed_v_unique").on("sealed_v", ["v"]));
    }
}

struct Same;

#[async_trait::async_trait]
impl DataUpgrade for Same {
    fn name(&self) -> &'static str {
        "u0001_same"
    }

    fn after(&self) -> &'static str {
        "m0002_loosen"
    }

    async fn up(&self, context: &UpgradeContext) -> Result<(), Error> {
        execute_sql(context.database(), "UPDATE sealed_v SET v = 'same'").await;
        Ok(())
    }

    async fn down(&self, context: &UpgradeContext) -> Result<(), Error> {
        execute_sql(context.database(), "UPDATE sealed_v SET v = CAST(id AS TEXT)").await;
        Ok(())
    }
}

async fn execute_sql(database: &Database, sql: &str) {
    let backend = database.write().get_database_backend();
    sea_orm::ConnectionTrait::execute_raw(
        database.write(),
        autoxide_kernel::database::statement(backend, sql, []),
    )
    .await
    .unwrap();
}

/// Chạy thử không đo được một bước (cần data upgrade lùi trước): in "Not measured", lùi thật đòi `--accept-data-loss`
/// và nói rõ vì sao; có cờ thì lùi xong.
#[tokio::test]
async fn buoc_khong_do_duoc_doi_accept_data_loss() {
    TestDatabase::run(async |test| {
        let Setup { database, mut lock } = setup(test).await;
        let sealed = ModuleMigrations::new("sealed", vec![Box::new(SealedTable), Box::new(Loosen)])
            .with_upgrades(vec![Box::new(Same)]);
        let migrator = Migrator::new(vec![sealed]).unwrap();
        migrator.up(&database).await.unwrap();
        for id in ["00000000-0000-7000-8000-000000000001", "00000000-0000-7000-8000-000000000002"] {
            execute_sql(
                &database,
                &format!("INSERT INTO sealed_v (id, v) VALUES ('{id}', 'same')"),
            )
            .await;
        }
        let releases = releases(migrator.names(), &["sealed/m0002_loosen", "sealed/u0001_same"]);
        let context = Context { releases: &releases, migrator: &migrator, database: &database };
        let dry = execute(&arguments(true, false, false), &context, &mut lock).await.unwrap();
        assert!(dry.output.contains("Not measured: sealed/m0002_loosen"), "{}", dry.output);

        let refused =
            execute(&arguments(false, false, true), &context, &mut lock).await.err().unwrap();
        assert!(refused.contains("could not check 1 step(s)"), "{refused}");
        assert!(refused.contains("--accept-data-loss"), "{refused}");
        assert!(pending(&migrator, &database).await.is_empty(), "không đổi gì");

        let done = execute(&arguments(false, true, true), &context, &mut lock).await.unwrap();
        assert!(!done.failed, "{}", done.output);
        assert_eq!(
            pending(&migrator, &database).await,
            ["sealed/m0002_loosen", "sealed/u0001_same"]
        );
        lock.release().await.unwrap();
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}
