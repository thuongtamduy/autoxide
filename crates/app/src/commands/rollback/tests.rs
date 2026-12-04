//! `autoxide rollback --to` trên cả SQLite và Postgres (bước 71 G3).

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_host::tenancy::NewPlacement;
use autoxide_kernel::config::ConfigSource;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{DataUpgrade, ModuleMigrations, UpgradeContext};
use autoxide_kernel::tenancy::{PlacementKind, TenancyConfig, TenancyMode};
use autoxide_testkit::TestDatabase;

/// Migration cũ nhất của kernel có ở bản "mới" của bảng phiên bản giả; mọi migration kernel sau nó cũng thuộc bản
/// mới (migration sau thêm vào không làm bài này đỏ).
const NEWEST: &str = "kernel/m0043_migration_run_kind";

/// Chuỗi audit có khoá (bước 71 G16) phát hành cùng bảng khoá `kernel/k0003_key_tables`: lùi `k0003` mà `audit` còn
/// `v2` là trạng thái không có ở bản phát hành thật nào, nên bản giả cũng đặt chúng cùng một bản.
/// Migration đầu tiên của phần đó; mọi migration `audit` sau nó cũng thuộc cùng bản.
const RELEASED_WITH_KEYS: &str = "audit/m0008_keyed_chain";

/// Các migration kernel từ [`NEWEST`] trở đi, theo thứ tự chạy, cùng các migration `audit` từ [`RELEASED_WITH_KEYS`].
fn newest(names: &[String]) -> Vec<String> {
    let audit: Vec<&String> = names
        .iter()
        .filter(|name| name.starts_with("audit/"))
        .skip_while(|name| name.as_str() != RELEASED_WITH_KEYS)
        .collect();
    names
        .iter()
        .skip_while(|name| name.as_str() != NEWEST)
        .filter(|name| name.starts_with("kernel/") || audit.contains(name))
        .cloned()
        .collect()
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

struct Setup {
    database: Database,
    registry: DatabaseRegistry,
    placements: Placements,
    p1: Database,
}

/// Database chính đủ migration, chế độ nhiều khách, một placement `p1`.
async fn setup(test: &TestDatabase) -> Setup {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let settings = crate::settings::read(&source).unwrap();
    let database = Database::connect(&settings.config.database).await.unwrap();
    let registry = autoxide_host::tenancy::registry(
        database.clone(),
        settings.config.database.clone(),
        TenancyConfig::with_mode(TenancyMode::Multi),
    );
    let placements = autoxide_host::tenancy::placements(&settings.modules, &registry).unwrap();
    placements.up_all().await.unwrap();
    let url = test.extra_database().await.unwrap();
    let new = NewPlacement::new("p1", PlacementKind::Dedicated, url.parse().unwrap());
    placements.add(new).await.unwrap();
    placements.up_all().await.unwrap();
    let id = placements.list().await.unwrap().into_iter().find(|p| p.name == "p1").unwrap().id;
    let p1 = registry.placement_database(PlacementId::from_uuid(id)).await.unwrap();
    Setup { database, registry, placements, p1 }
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

/// Lùi database chính và placement về bản trước: chạy thử không đổi gì; cột chỉ toàn giá trị mặc định không
/// tính là mất dữ liệu; thiếu `--yes` thì từ chối kèm kế hoạch; chạy thật gỡ đúng migration mới ở mọi database.
#[tokio::test]
async fn lui_database_chinh_va_placement_ve_ban_truoc() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let settings = crate::settings::read(&source).unwrap();
        let migrator = settings.modules.migrator().unwrap().keyed_on(&setup.database);
        let newer = newest(&migrator.names());
        assert_eq!(newer.first().map(String::as_str), Some(NEWEST));
        let releases =
            releases(migrator.names(), &newer.iter().map(String::as_str).collect::<Vec<_>>());
        let context = Context {
            releases: &releases,
            migrator: &migrator,
            registry: &setup.registry,
            placements: &setup.placements,
        };
        let mut main_lock = setup.placements.lock_main(LOCK_WAIT).await.unwrap();

        let dry = execute(&arguments(true, false, false), &context, &mut main_lock).await.unwrap();
        assert_eq!(dry.output.matches(&format!("Revert {NEWEST}\n")).count(), 2, "{}", dry.output);
        assert!(
            dry.output.contains("== p1 ==") && dry.output.contains("Dry run"),
            "{}",
            dry.output
        );
        // `kind` chỉ có giá trị mặc định (`placements`), hai cột phiên bản toàn NULL, bảng mới của các migration
        // sau còn trống: lùi không mất gì (bảng trống bị bỏ vẫn được liệt kê, với 0 dòng) — trừ đúng phần G16: chữ ký
        // đầu chuỗi audit và khoá chuỗi (`u0001` ký đầu chuỗi của khách mặc định lúc migrate). Mất chúng là mất khả năng
        // kiểm chuỗi, nên lùi thật đòi `--accept-data-loss`.
        let keyed_chain = [
            "Drops column audit_chain.key_id (1 value(s))",
            "Drops column audit_chain.mac (1 value(s))",
            "Drops column audit_chain.v2_from (1 value(s))",
            "Drops table kernel_data_keys (1 row(s))",
        ];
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
                2,
                "{lost}: {}",
                dry.output
            );
        }
        assert!(
            migrator.pending(&setup.database).await.unwrap().is_empty(),
            "chạy thử không đổi gì"
        );

        let refused =
            execute(&arguments(false, false, true), &context, &mut main_lock).await.err().unwrap();
        assert!(refused.contains("--accept-data-loss"), "{refused}");
        let refused =
            execute(&arguments(false, true, false), &context, &mut main_lock).await.err().unwrap();
        assert!(refused.contains("--yes"), "{refused}");

        let done = execute(&arguments(false, true, true), &context, &mut main_lock).await.unwrap();
        assert!(!done.failed && done.output.contains("Rolled back to 0.0.1"), "{}", done.output);
        for target in [&setup.database, &setup.p1] {
            assert_eq!(pending(&migrator, target).await, newer);
        }
        let again =
            execute(&arguments(true, false, false), &context, &mut main_lock).await.unwrap();
        assert!(again.output.contains("Nothing to roll back"), "{}", again.output);
        main_lock.release().await.unwrap();
        migrator.up(&setup.database).await.unwrap();
        setup.database.close().await.unwrap();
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

impl MigrationName for CreateTable {
    fn name(&self) -> &str {
        self.0
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateTable {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(Table::create().table(self.1).col(schema::pk_uuid("id")).to_owned())
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table(self.1).to_owned()).await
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

/// Placement hỏng giữa chừng (data upgrade lùi lỗi): database chính không bị đụng, lượt ghi `failed`; chạy lại
/// làm tiếp tới xong. Module không có trong bảng phiên bản (ở đây là mọi module thật) để nguyên, trừ khi có
/// `--revert-untracked`.
#[tokio::test]
async fn placement_hong_thi_khong_lui_database_chinh_roi_chay_lai_duoc() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let outside = ModuleMigrations::new(
            "outside",
            vec![Box::new(CreateTable("m0001_create_thing", "outside_thing"))],
        );
        let migrator = Migrator::new(vec![flaky(), outside]).unwrap().keyed_on(&setup.database);
        migrator.up(&setup.database).await.unwrap();
        migrator.up(&setup.p1).await.unwrap();
        // `outside` (như module ghép từ ngoài) không có trong bảng phiên bản.
        let flaky_names: Vec<String> =
            migrator.names().into_iter().filter(|name| name.starts_with("flaky/")).collect();
        let releases = releases(flaky_names, &["flaky/m0002_create_extra", "flaky/u0001_fill"]);
        let context = Context {
            releases: &releases,
            migrator: &migrator,
            registry: &setup.registry,
            placements: &setup.placements,
        };
        let mut main_lock = setup.placements.lock_main(LOCK_WAIT).await.unwrap();
        FAIL_DOWN.store(true, Ordering::SeqCst);

        let dry = execute(&arguments(true, false, false), &context, &mut main_lock).await.unwrap();
        assert!(dry.output.contains("Revert flaky/u0001_fill (data upgrade)"), "{}", dry.output);
        assert!(
            dry.output.contains("not tracked by the release table, left as is: outside"),
            "{}",
            dry.output
        );
        assert!(!dry.output.contains("Revert outside/"), "{}", dry.output);
        let mut all = arguments(true, false, false);
        all.revert_untracked = true;
        let dry_all = execute(&all, &context, &mut main_lock).await.unwrap();
        assert!(dry_all.output.contains("Revert outside/m0001_create_thing"), "{}", dry_all.output);

        let first =
            execute(&arguments(false, false, true), &context, &mut main_lock).await.unwrap();
        assert!(first.failed, "{}", first.output);
        assert!(first.output.contains("main database was NOT rolled back"), "{}", first.output);
        assert!(
            pending(&migrator, &setup.database).await.is_empty(),
            "database chính không bị đụng"
        );
        // p1 đã lùi được một phần, đang `behind` (khách nhận 503 tới khi xong).
        let p1 =
            setup.placements.list().await.unwrap().into_iter().find(|p| p.name == "p1").unwrap();
        assert_eq!(p1.schema_state, "behind");

        let second =
            execute(&arguments(false, false, true), &context, &mut main_lock).await.unwrap();
        assert!(!second.failed, "{}", second.output);
        for target in [&setup.database, &setup.p1] {
            assert_eq!(
                pending(&migrator, target).await,
                ["flaky/m0002_create_extra", "flaky/u0001_fill"]
            );
        }
        // Hai lượt `rollback`: lần đầu `failed` (nêu p1), lần sau `done`.
        let select = sea_orm::sea_query::Query::select()
            .columns(["status", "error"].map(sea_orm::sea_query::Alias::new))
            .from(sea_orm::sea_query::Alias::new("kernel_migration_runs"))
            .and_where(
                sea_orm::sea_query::Expr::col(sea_orm::sea_query::Alias::new("kind"))
                    .eq("rollback"),
            )
            .order_by(sea_orm::sea_query::Alias::new("id"), sea_orm::sea_query::Order::Asc)
            .to_owned();
        let rows =
            sea_orm::ConnectionTrait::query_all(setup.database.read(), &select).await.unwrap();
        let runs: Vec<(String, Option<String>)> = rows
            .into_iter()
            .map(|row| (row.try_get("", "status").unwrap(), row.try_get("", "error").unwrap()))
            .collect();
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert_eq!(runs[0].0, "failed");
        assert!(runs[0].1.as_deref().unwrap_or("").starts_with("p1: "), "{runs:?}");
        assert_eq!((runs[1].0.as_str(), runs[1].1.as_deref()), ("done", None));
        main_lock.release().await.unwrap();
        setup.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// `down` hỏng ngay trong chạy thử (bảng của migration đã bị bỏ tay): lệnh từ chối, không đổi gì.
#[tokio::test]
async fn down_hong_trong_chay_thu_thi_tu_choi_sach() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let migrator = Migrator::new(vec![flaky()]).unwrap().keyed_on(&setup.database);
        migrator.up(&setup.database).await.unwrap();
        let releases =
            releases(migrator.names(), &["flaky/m0002_create_extra", "flaky/u0001_fill"]);
        let context = Context {
            releases: &releases,
            migrator: &migrator,
            registry: &setup.registry,
            placements: &setup.placements,
        };
        SchemaManager::new(setup.database.write())
            .drop_table(Table::drop().table("flaky_extra").to_owned())
            .await
            .unwrap();
        let mut main_lock = setup.placements.lock_main(LOCK_WAIT).await.unwrap();
        let error =
            execute(&arguments(true, false, false), &context, &mut main_lock).await.err().unwrap();
        assert!(error.starts_with("main: ") && error.contains("cannot measure"), "{error}");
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
        assert!(pending(&migrator, &setup.database).await.is_empty(), "không đổi gì");
        main_lock.release().await.unwrap();
        setup.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Bản đích còn `m0043` (lượt đóng SAU khi lùi database chính) mà migration bị gỡ bỏ cột của sổ lượt (`backup`,
/// m0045): đóng lượt không được đọc lại cột đã mất — job nâng cấp của CI (`rollback --to 0.21.0`) từng hỏng ở đây
/// trên Postgres.
#[tokio::test]
async fn lui_bo_cot_cua_so_luot_van_dong_duoc_luot() {
    const RECORDS: &str = "kernel/m0045_upgrade_records";
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let settings = crate::settings::read(&source).unwrap();
        let migrator = settings.modules.migrator().unwrap().keyed_on(&setup.database);
        let names = migrator.names();
        assert!(names.iter().any(|name| name == RECORDS), "{names:?}");
        let newer: Vec<String> = names
            .iter()
            .skip_while(|name| name.as_str() != RECORDS)
            .filter(|name| name.starts_with("kernel/"))
            .cloned()
            .collect();
        let releases =
            releases(names.clone(), &newer.iter().map(String::as_str).collect::<Vec<_>>());
        let context = Context {
            releases: &releases,
            migrator: &migrator,
            registry: &setup.registry,
            placements: &setup.placements,
        };
        let mut main_lock = setup.placements.lock_main(LOCK_WAIT).await.unwrap();
        let done = execute(&arguments(false, true, true), &context, &mut main_lock).await.unwrap();
        assert!(!done.failed && done.output.contains("Rolled back to 0.0.1"), "{}", done.output);
        for target in [&setup.database, &setup.p1] {
            assert_eq!(pending(&migrator, target).await, newer);
        }
        main_lock.release().await.unwrap();
        migrator.up(&setup.database).await.unwrap();
        setup.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Database chính đã lùi qua m0045 (cột `kernel_migration_runs.backup` mất) mà lượt chưa xong, vd một `down` cũ từ
/// chối giữa chừng: sổ lượt vẫn dùng được — mở, nhận, dọn và đóng lượt không chạm cột đó (chạy lại `rollback --to`
/// từng hỏng `no such column`).
#[tokio::test]
async fn so_luot_dung_duoc_khi_da_lui_qua_cot_moi() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let settings = crate::settings::read(&source).unwrap();
        let migrator = settings.modules.migrator().unwrap().keyed_on(&setup.database);
        // Lùi từng bước tới hết m0045 (sau nó còn migration khác của kernel, vd `k0002_trace_context`).
        let mut names = Vec::new();
        while names.last().map(String::as_str) != Some("m0045_upgrade_records") {
            let reverted = migrator.down(&setup.database, "kernel", 1).await.unwrap();
            assert_eq!(reverted.len(), 1, "đã lùi hết mà chưa gặp m0045: {names:?}");
            names.push(reverted[0].name.clone());
        }
        let lock = setup.placements.lock(LOCK_WAIT).await.unwrap();
        // Lượt bỏ dở của một tiến trình đã dừng: lượt sau dọn nó (đọc + đóng), rồi mở lượt mới.
        let stale = setup.placements.begin_rollback_run(&lock, "0.0.2", "0.0.1").await.unwrap();
        let run = setup.placements.begin_rollback_run(&lock, "0.0.2", "0.0.1").await.unwrap();
        assert_ne!(stale, run);
        setup.placements.finish_run(run, None).await.unwrap();
        lock.release().await.unwrap();
        // Lượt migrate placement thường (claim, chạy, đóng) cũng vậy.
        setup.placements.up_placements(None).await.unwrap();
        migrator.up(&setup.database).await.unwrap();
        setup.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

// Module `sealed`: m0002 bỏ unique index (`down` tạo lại); upgrade `u0001` (sau m0002) làm mọi giá trị trùng nhau, `down`
// trả lại giá trị riêng — như `webhooks/m0007` + `u0001_seal_secrets`: chạy thử không đo được `down` của m0002.
struct SealedTable;

impl MigrationName for SealedTable {
    fn name(&self) -> &str {
        "m0001_create_v"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for SealedTable {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("sealed_v")
                    .col(schema::pk_uuid("id"))
                    .col(schema::string_len("v", 64))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("sealed_v_unique")
                    .table("sealed_v")
                    .col("v")
                    .unique()
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("sealed_v").to_owned()).await
    }
}

struct Loosen;

impl MigrationName for Loosen {
    fn name(&self) -> &str {
        "m0002_loosen"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Loosen {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name("sealed_v_unique").table("sealed_v").to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_index(
                Index::create()
                    .name("sealed_v_unique")
                    .table("sealed_v")
                    .col("v")
                    .unique()
                    .to_owned(),
            )
            .await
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
        let setup = setup(test).await;
        let sealed = ModuleMigrations::new("sealed", vec![Box::new(SealedTable), Box::new(Loosen)])
            .with_upgrades(vec![Box::new(Same)]);
        let migrator = Migrator::new(vec![sealed]).unwrap().keyed_on(&setup.database);
        migrator.up(&setup.database).await.unwrap();
        for id in ["00000000-0000-7000-8000-000000000001", "00000000-0000-7000-8000-000000000002"] {
            execute_sql(
                &setup.database,
                &format!("INSERT INTO sealed_v (id, v) VALUES ('{id}', 'same')"),
            )
            .await;
        }
        let releases = releases(migrator.names(), &["sealed/m0002_loosen", "sealed/u0001_same"]);
        let context = Context {
            releases: &releases,
            migrator: &migrator,
            registry: &setup.registry,
            placements: &setup.placements,
        };
        let mut main_lock = setup.placements.lock_main(LOCK_WAIT).await.unwrap();
        let dry = execute(&arguments(true, false, false), &context, &mut main_lock).await.unwrap();
        assert!(dry.output.contains("Not measured: sealed/m0002_loosen"), "{}", dry.output);

        let refused =
            execute(&arguments(false, false, true), &context, &mut main_lock).await.err().unwrap();
        assert!(refused.contains("could not check 1 step(s)"), "{refused}");
        assert!(refused.contains("--accept-data-loss"), "{refused}");
        assert!(pending(&migrator, &setup.database).await.is_empty(), "không đổi gì");

        let done = execute(&arguments(false, true, true), &context, &mut main_lock).await.unwrap();
        assert!(!done.failed, "{}", done.output);
        assert_eq!(
            pending(&migrator, &setup.database).await,
            ["sealed/m0002_loosen", "sealed/u0001_same"]
        );
        main_lock.release().await.unwrap();
        setup.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Lần lùi trước đã gỡ m0043 (sổ lượt) trên database chính rồi dừng: lần sau vẫn lùi được, chỉ không ghi lượt.
#[tokio::test]
async fn lui_khi_database_chinh_da_mat_so_luot() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let settings = crate::settings::read(&source).unwrap();
        let migrator = settings.modules.migrator().unwrap().keyed_on(&setup.database);
        let names = migrator.names();
        let newer = newest(&names);
        // Như `rollback` lùi thật: `audit` (đăng ký sau) lùi trước `kernel`.
        for module in ["audit", "kernel"] {
            let prefix = format!("{module}/");
            let steps = newer.iter().filter(|name| name.starts_with(&prefix)).count();
            let count = <u32 as TryFrom<usize>>::try_from(steps).unwrap();
            migrator.down(&setup.database, module, count).await.unwrap();
        }
        let releases = releases(names, &newer.iter().map(String::as_str).collect::<Vec<_>>());
        let context = Context {
            releases: &releases,
            migrator: &migrator,
            registry: &setup.registry,
            placements: &setup.placements,
        };
        let mut main_lock = setup.placements.lock_main(LOCK_WAIT).await.unwrap();
        let done = execute(&arguments(false, true, true), &context, &mut main_lock).await.unwrap();
        assert!(!done.failed, "{}", done.output);
        assert!(done.output.contains("not recorded as a run"), "{}", done.output);
        assert_eq!(pending(&migrator, &setup.p1).await, newer);
        main_lock.release().await.unwrap();
        migrator.up(&setup.database).await.unwrap();
        setup.database.close().await.unwrap();
    })
    .await
    .unwrap();
}
