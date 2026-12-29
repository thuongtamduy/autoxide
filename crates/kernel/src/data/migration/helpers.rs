//! The helper tables that the kernel defines and a module owns (`<module>_events`, `<module>_jobs`,
//! `<module>_throttle`, `<module>_antispam_nonces`), created in the module's own migration.
//!
//! **Kernel upgrades of helper tables.** A module creates a helper table once, in a migration that is released and
//! then never edited, so [`helper_tables`] always creates the table's first shape. When the kernel needs more (an
//! index, a column), it declares a helper upgrade (`h0001_<what>`, [`UPGRADES`]): the migrator adds it to every module
//! whose migration creates that helper table, right after that migration, and records it in the module's own history
//! table `<module>_migrations` like a migration of the module. So a module of another repository gets it too, without
//! a new migration; `migrate down`, `rollback` and backups treat it like any other step (reverting it, before the
//! table goes, undoes only the kernel's change). A helper upgrade runs in the migration's transaction on both
//! databases and is re-runnable (`IF NOT EXISTS` / `IF EXISTS`).

use super::Plan;

/// A kernel helper table inside a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HelperTable {
    /// `<module>_events`: the transactional outbox behind `Outbox::record` (`StartContext::kernel::<Outbox>()`).
    Events,
    /// `<module>_jobs`: the job queue behind `StartContext::kernel::<JobQueue>()`, `StartContext::job` and
    /// `Manifest::schedules`.
    Jobs,
    /// `<module>_throttle`: the counters behind [`Throttle`](crate::throttle::Throttle).
    Throttle,
    /// `<module>_antispam_nonces`: the used form tokens behind [`SpamGuard`](crate::antispam::SpamGuard).
    AntispamNonces,
}

/// Adds the steps that create the kernel's helper tables `tables` for `module`, in their current shape, to
/// `plan`. Call it in the `up` of the module's migration, and [`drop_helper_tables`] with the same tables in its
/// `down`:
///
/// ```
/// use autoxide_kernel::migration::{HelperTable, Migration, Plan, drop_helper_tables, helper_tables};
///
/// const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];
///
/// struct CreateBookmarks;
///
/// impl Migration for CreateBookmarks {
///     fn name(&self) -> &'static str {
///         "m0001_create_bookmarks"
///     }
///
///     fn up(&self, plan: &mut Plan) {
///         // … the module's own tables …
///         helper_tables(plan, "bookmarks", HELPERS);
///     }
///
///     fn down(&self, plan: &mut Plan) {
///         drop_helper_tables(plan, "bookmarks", HELPERS);
///         // … the module's own tables …
///     }
/// }
/// ```
///
/// The order of `tables` does not matter; a table named twice counts once.
///
/// Call it the same way on both databases: the kernel finds which helper tables a migration creates (to add its
/// helper upgrades right after it) by recording the migration's `up` once with the SQLite backend, so a call made
/// only on the Postgres branch of a migration is missed.
pub fn helper_tables(plan: &mut Plan, module: &str, tables: &[HelperTable]) {
    // Thứ tự cố định, không theo thứ tự của `tables`: cùng một module luôn ra cùng một schema.
    if tables.contains(&HelperTable::Events) {
        crate::event::migration::create_table(plan, module);
        plan.created_helper(HelperTable::Events);
    }
    if tables.contains(&HelperTable::Jobs) {
        crate::job::migration::create_table(plan, module);
        plan.created_helper(HelperTable::Jobs);
    }
    if tables.contains(&HelperTable::Throttle) {
        crate::throttle::create_table(plan, module);
        plan.created_helper(HelperTable::Throttle);
    }
    if tables.contains(&HelperTable::AntispamNonces) {
        crate::antispam::create_table(plan, module);
        plan.created_helper(HelperTable::AntispamNonces);
    }
}

/// Adds the steps that drop the helper tables `tables` of `module` to `plan`: the `down` of
/// [`helper_tables`].
pub fn drop_helper_tables(plan: &mut Plan, module: &str, tables: &[HelperTable]) {
    if tables.contains(&HelperTable::AntispamNonces) {
        crate::antispam::drop_table(plan, module);
    }
    if tables.contains(&HelperTable::Throttle) {
        crate::throttle::drop_table(plan, module);
    }
    if tables.contains(&HelperTable::Jobs) {
        crate::job::migration::drop_table(plan, module);
    }
    if tables.contains(&HelperTable::Events) {
        crate::event::migration::drop_table(plan, module);
    }
}

/// The names of every helper table the kernel may keep for `module` (whether or not the module creates them).
pub(crate) fn helper_table_names(module: &str) -> [String; 5] {
    [
        crate::event::table_name(module),
        crate::job::table_name(module),
        crate::throttle::table_name(module),
        crate::antispam::nonce::table_name(module),
        crate::sync::table_name(module),
    ]
}

/// A kernel upgrade of one helper table (see the top of the file). Its steps take the module whose table it upgrades.
pub(crate) struct HelperUpgrade {
    /// `h0001_<what>`: the key in the history table of each module, never changed.
    pub(crate) name: &'static str,
    pub(crate) table: HelperTable,
    pub(crate) up: fn(&mut Plan, &str),
    pub(crate) down: fn(&mut Plan, &str),
}

impl std::fmt::Debug for HelperUpgrade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperUpgrade").field("name", &self.name).finish_non_exhaustive()
    }
}

/// Every helper upgrade, in the order they run. Append only: a released upgrade is never edited or removed.
// Thêm phần tử mới ở cuối, tên `h<số kế tiếp>_…`; không sửa phần tử đã phát hành (như migration đã phát hành).
// Bước h tự giữ luật "mở rộng rồi thu hẹp" (chỉ thêm index / cột cho phép NULL, không bỏ hay đổi gì bản đang chạy
// cần): gate `migration-safety` chỉ quét migration của module, không quét bước ở đây.
pub(crate) const UPGRADES: &[HelperUpgrade] = &[
    HelperUpgrade {
        name: "h0001_jobs_dead_letter_idx",
        table: HelperTable::Jobs,
        up: crate::job::migration::add_dead_letter_index,
        down: crate::job::migration::drop_dead_letter_index,
    },
    HelperUpgrade {
        name: "h0002_events_request_origin",
        table: HelperTable::Events,
        up: crate::event::migration::add_origin_columns,
        down: crate::event::migration::drop_origin_columns,
    },
    HelperUpgrade {
        name: "h0003_jobs_hidden",
        table: HelperTable::Jobs,
        up: crate::job::migration::add_hidden_column,
        down: crate::job::migration::drop_hidden_column,
    },
    HelperUpgrade {
        name: "h0004_events_via_mcp",
        table: HelperTable::Events,
        up: crate::event::migration::add_via_mcp_column,
        down: crate::event::migration::drop_via_mcp_column,
    },
];

/// The helper upgrades that follow `migration` of a module: those of the helper tables it creates (in the order of
/// [`UPGRADES`]), minus the tables in `seen` (created by an earlier migration of the module), which it adds them to.
pub(crate) fn upgrades_after(
    migration: &dyn super::Migration,
    seen: &mut Vec<HelperTable>,
) -> Vec<&'static HelperUpgrade> {
    // Kế hoạch chỉ ghi lại bước, không chạy: biết migration tạo bảng phụ nào mà không cần database.
    let mut plan = Plan::new(crate::config::DatabaseBackend::Sqlite);
    migration.up(&mut plan);
    let created: Vec<HelperTable> =
        plan.helpers().iter().copied().filter(|table| !seen.contains(table)).collect();
    seen.extend(created.iter().copied());
    UPGRADES.iter().filter(|upgrade| created.contains(&upgrade.table)).collect()
}

/// Whether `name` has the shape of a helper upgrade (`h` and a digit): reserved for the kernel.
pub(crate) fn is_helper_upgrade_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next() == Some('h') && chars.next().is_some_and(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use crate::migration::{Migrator, ModuleMigrations, test_migration};
    use autoxide_testkit::TestDatabase;
    use sea_orm::ConnectionTrait as _;

    fn jobs_in(name: &'static str) -> Box<dyn crate::migration::Migration> {
        test_migration(
            name,
            |plan| helper_tables(plan, "demo", &[HelperTable::Jobs]),
            |plan| drop_helper_tables(plan, "demo", &[HelperTable::Jobs]),
        )
    }

    fn plain(name: &'static str) -> Box<dyn crate::migration::Migration> {
        test_migration(name, |_| {}, |_| {})
    }

    fn demo() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new(
            "demo",
            vec![jobs_in("m0001_jobs"), plain("m0002_later")],
        )])
        .unwrap()
    }

    #[test]
    fn nang_cap_bang_phu_dung_ngay_sau_migration_tao_bang() {
        assert_eq!(
            demo().names(),
            [
                "demo/m0001_jobs",
                "demo/h0001_jobs_dead_letter_idx",
                "demo/h0003_jobs_hidden",
                "demo/m0002_later"
            ]
        );
        // Bảng tạo ở migration sau: nâng cấp theo sau đúng migration đó; module không có bảng phụ: không có gì thêm.
        let later = Migrator::new(vec![
            ModuleMigrations::new("late", vec![plain("m0001_a"), jobs_in("m0002_jobs")]),
            ModuleMigrations::new("bare", vec![plain("m0001_a")]),
        ])
        .unwrap();
        assert_eq!(
            later.names(),
            [
                "late/m0001_a",
                "late/m0002_jobs",
                "late/h0001_jobs_dead_letter_idx",
                "late/h0003_jobs_hidden",
                "bare/m0001_a"
            ]
        );
        // Tạo hai lần (bỏ rồi tạo lại): nâng cấp chỉ một lần, sau lần tạo đầu.
        let twice = Migrator::new(vec![ModuleMigrations::new(
            "demo",
            vec![jobs_in("m0001_jobs"), jobs_in("m0002_jobs_again")],
        )])
        .unwrap();
        assert_eq!(twice.names().iter().filter(|name| name.contains("h0001")).count(), 1);
    }

    #[test]
    fn ten_h_va_so_danh_cho_kernel() {
        let error = Migrator::new(vec![ModuleMigrations::new("demo", vec![plain("h0001_mine")])])
            .unwrap_err()
            .to_string();
        assert!(error.contains("reserved for the kernel"), "{error}");
        assert!(Migrator::new(vec![ModuleMigrations::new("demo", vec![plain("hello")])]).is_ok());
    }

    async fn connect(test: &TestDatabase) -> Database {
        let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = crate::config::Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        Database::connect(&config.database).await.unwrap()
    }

    /// Whether the index `name` exists, from the catalog of either database.
    async fn has_index(database: &Database, name: &str) -> bool {
        let sql = match database.backend() {
            crate::config::DatabaseBackend::Postgres => format!(
                "SELECT COUNT(*) AS found FROM pg_indexes WHERE schemaname = CURRENT_SCHEMA() AND indexname = '{name}'"
            ),
            _ => format!(
                "SELECT COUNT(*) AS found FROM sqlite_master WHERE type = 'index' AND name = '{name}'"
            ),
        };
        let statement =
            sea_orm::Statement::from_string(database.write().get_database_backend(), sql);
        let row = database.write().query_one_raw(statement).await.unwrap().unwrap();
        row.try_get::<i64>("", "found").unwrap() > 0
    }

    const INDEX: &str = "demo_jobs_dead_letter_idx";

    // Database của bản cũ (bảng phụ đã có, chưa có nâng cấp): `up` thêm đúng bước nâng cấp; chạy lại bước đó không lỗi;
    // `rollback` về bản cũ gỡ riêng nó dù migration sau nó được giữ; `down` hết thì gỡ nó trước khi bỏ bảng.
    #[tokio::test]
    async fn nang_cap_bang_phu_ap_cho_database_cu_va_lui_duoc() {
        TestDatabase::run(async |test| {
            let database = connect(test).await;
            let migrator = demo();
            let old = |_: &str, name: &str| !is_helper_upgrade_name(name);
            migrator.up_where(&database, &old).await.unwrap();
            assert!(!has_index(&database, INDEX).await);

            let done = migrator.up(&database).await.unwrap();
            let names: Vec<&str> = done.iter().map(|state| state.name.as_str()).collect();
            assert_eq!(names, ["h0001_jobs_dead_letter_idx", "h0003_jobs_hidden"]);
            assert!(has_index(&database, INDEX).await);
            assert!(migrator.pending(&database).await.unwrap().is_empty());
            // Đúng một lần: chạy `up` lại không còn gì.
            assert!(migrator.up(&database).await.unwrap().is_empty());

            // Chạy lại các bước của nâng cấp trên database đã có: không lỗi (IF NOT EXISTS / IF EXISTS).
            for _ in 0..2 {
                let transaction = database.begin_write().await.unwrap();
                let mut plan = Plan::new(database.backend());
                (UPGRADES[0].up)(&mut plan, "demo");
                plan.run(&transaction).await.unwrap();
                transaction.commit().await.unwrap();
            }

            // Bản đích không biết `h0001`: gỡ riêng nó, giữ `m0002_later` chạy sau nó.
            #[cfg(feature = "host")]
            {
                let reverted =
                    crate::migration::rollback::rollback(&migrator, &database, &old).await.unwrap();
                let names: Vec<&str> = reverted.iter().map(|state| state.name.as_str()).collect();
                assert_eq!(names, ["h0003_jobs_hidden", "h0001_jobs_dead_letter_idx"]);
                assert!(!has_index(&database, INDEX).await);
                migrator.up(&database).await.unwrap();

                // Module bản phát hành không theo dõi (giữ mọi migration của nó): bản của kernel vẫn quyết bước h — bản
                // đích của kernel chưa có `h0001` thì gỡ, để binary bản cũ không thấy tên lạ.
                let untracked =
                    |module: &str, name: &str| module == "demo" || !is_helper_upgrade_name(name);
                let reverted =
                    crate::migration::rollback::rollback(&migrator, &database, &untracked)
                        .await
                        .unwrap();
                let names: Vec<&str> = reverted.iter().map(|state| state.name.as_str()).collect();
                assert_eq!(names, ["h0003_jobs_hidden", "h0001_jobs_dead_letter_idx"]);
                migrator.up(&database).await.unwrap();

                // Bản đích của kernel có `h0001` nhưng gỡ migration tạo bảng: bước h đi theo, không để dòng `h…` khi
                // bảng đã mất.
                let kernel_only = |module: &str, _: &str| module == crate::ops::builtin::NAME;
                let reverted =
                    crate::migration::rollback::rollback(&migrator, &database, &kernel_only)
                        .await
                        .unwrap();
                let names: Vec<&str> = reverted.iter().map(|state| state.name.as_str()).collect();
                assert_eq!(
                    names,
                    [
                        "m0002_later",
                        "h0003_jobs_hidden",
                        "h0001_jobs_dead_letter_idx",
                        "m0001_jobs"
                    ]
                );
                assert_eq!(migrator.pending(&database).await.unwrap().len(), 4);
                migrator.up(&database).await.unwrap();
            }
            let reverted = migrator.down(&database, "demo", 4).await.unwrap();
            let names: Vec<&str> = reverted.iter().map(|state| state.name.as_str()).collect();
            assert_eq!(
                names,
                ["m0002_later", "h0003_jobs_hidden", "h0001_jobs_dead_letter_idx", "m0001_jobs"]
            );
            assert!(!has_index(&database, INDEX).await);
            // Lên lại từ đầu: bảng và index như database mới.
            migrator.up(&database).await.unwrap();
            assert!(has_index(&database, INDEX).await);
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    // Module thêm migration SAU khi database đã có `h0001`: bước đã ghi giữ nguyên tên và chỗ (ngay sau migration tạo
    // bảng, không ở cuối danh sách — chỗ đó không bao giờ đổi khi module thêm migration), `up` chỉ chạy migration mới,
    // `rollback` về bản trước chỉ gỡ migration mới, `down` đi ngược đúng thứ tự.
    #[tokio::test]
    async fn migration_moi_sau_nang_cap_bang_phu_giu_thu_tu() {
        TestDatabase::run(async |test| {
            let database = connect(test).await;
            demo().up(&database).await.unwrap();
            let newer = Migrator::new(vec![ModuleMigrations::new(
                "demo",
                vec![jobs_in("m0001_jobs"), plain("m0002_later"), plain("m0003_newest")],
            )])
            .unwrap();
            assert_eq!(
                newer.names(),
                [
                    "demo/m0001_jobs",
                    "demo/h0001_jobs_dead_letter_idx",
                    "demo/h0003_jobs_hidden",
                    "demo/m0002_later",
                    "demo/m0003_newest"
                ]
            );
            let done = newer.up(&database).await.unwrap();
            let names: Vec<&str> = done.iter().map(|state| state.name.as_str()).collect();
            assert_eq!(names, ["m0003_newest"]);
            #[cfg(feature = "host")]
            {
                let previous = demo().names();
                // Bản trước của kernel đã có `h0001` (bước h theo bản của kernel).
                let keep = |module: &str, name: &str| {
                    previous.contains(&format!("{module}/{name}"))
                        || (module == crate::ops::builtin::NAME && is_helper_upgrade_name(name))
                };
                let reverted =
                    crate::migration::rollback::rollback(&newer, &database, &keep).await.unwrap();
                let names: Vec<&str> = reverted.iter().map(|state| state.name.as_str()).collect();
                assert_eq!(names, ["m0003_newest"]);
                assert!(has_index(&database, INDEX).await);
                newer.up(&database).await.unwrap();
            }
            let reverted = newer.down(&database, "demo", 5).await.unwrap();
            let names: Vec<&str> = reverted.iter().map(|state| state.name.as_str()).collect();
            assert_eq!(
                names,
                [
                    "m0003_newest",
                    "m0002_later",
                    "h0003_jobs_hidden",
                    "h0001_jobs_dead_letter_idx",
                    "m0001_jobs"
                ]
            );
            assert!(!has_index(&database, INDEX).await);
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
