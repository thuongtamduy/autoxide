//! Ca lỗi tìm thấy khi rà lệnh `upgrade`, trên cả SQLite và Postgres.

use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::Storage;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};

use super::*;

/// Chế độ `multi` sau một lần nâng: database chính, sổ placement, và placement `names` (database trống của test, hay
/// cùng một database khi `same_database`), đã migrate.
struct Multi {
    database: Database,
    migrator: autoxide_kernel::unstable::migration::Migrator,
    urls: Vec<String>,
}

async fn multi(
    test: &TestDatabase,
    dir: &std::path::Path,
    names: &[&str],
    same_database: bool,
) -> Multi {
    let first = upgrade_in(test, dir, &Arguments::default(), "multi").await;
    assert_eq!(first.outcome, Outcome::Done, "{first:?}");
    let setup = settings_in(test.url(), dir, "multi");
    let database = Database::connect(&setup.config.database).await.unwrap();
    let registry = autoxide_host::tenancy::registry(
        database.clone(),
        setup.config.database.clone(),
        setup.config.tenancy.clone(),
    );
    let placements = autoxide_host::tenancy::placements(&setup.modules, &registry).unwrap();
    let mut urls: Vec<String> = Vec::new();
    for name in names {
        let url = match urls.first() {
            Some(url) if same_database => url.clone(),
            _ => test.extra_database().await.unwrap(),
        };
        placements
            .add(autoxide_host::tenancy::NewPlacement::new(
                *name,
                autoxide_kernel::unstable::tenancy::PlacementKind::Shared,
                url.parse().unwrap(),
            ))
            .await
            .unwrap();
        urls.push(url);
    }
    placements.up_all().await.unwrap();
    Multi { database, migrator: setup.modules.migrator().unwrap(), urls }
}

impl Multi {
    /// Gỡ `count` bước mới nhất của `audit` ở database `url` (như bản trước).
    async fn behind(&self, url: &str, dir: &std::path::Path, count: u32) {
        let target =
            Database::connect(&settings_in(url, dir, "multi").config.database).await.unwrap();
        self.migrator.down(&target, "audit", count).await.unwrap();
        target.close().await.unwrap();
    }

    /// Gỡ ở database `url` các bước cuối của `audit`, tới hết bước mới nhất ĐÃ PHÁT HÀNH (bảng
    /// `migration-releases.json`): database như bản phát hành trước. Bước chưa phát hành phía sau cũng gỡ (không viết
    /// cứng số bước: thêm migration cho `audit` không làm hỏng test). Trả số bước đã gỡ.
    async fn behind_release(&self, url: &str, dir: &std::path::Path) -> u32 {
        let table = crate::releases::MigrationReleases::embedded().unwrap();
        let latest = table.releases().last().unwrap().clone();
        let steps: Vec<String> = self
            .migrator
            .names()
            .into_iter()
            .filter_map(|name| name.strip_prefix("audit/").map(str::to_owned))
            .collect();
        let released =
            steps.iter().rposition(|name| table.in_release(&latest, "audit", name)).unwrap();
        let count = u32::try_from(steps.len() - released).unwrap();
        self.behind(url, dir, count).await;
        count
    }
}

/// Một dòng `kernel_backups` tốt cho `database`, xong lúc `at`, kèm (nếu `manifest`) file `backup.json` trong kho file.
async fn scheduled_backup(
    control: &Database,
    settings: Settings,
    database: &str,
    at: Timestamp,
    manifest: bool,
) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    let prefix = format!("kernel/backups/{database}/{id}/");
    let insert = Query::insert()
        .into_table(Alias::new("kernel_backups"))
        .columns(
            [
                "id",
                "database_key",
                "status",
                "storage_prefix",
                "started_at",
                "heartbeat_at",
                "finished_at",
                "autoxide_version",
            ]
            .map(Alias::new),
        )
        .values_panic([
            id.into(),
            database.into(),
            "succeeded".into(),
            prefix.clone().into(),
            at.into(),
            at.into(),
            at.into(),
            "0.0.0".into(),
        ])
        .to_owned();
    control.write().execute(&insert).await.unwrap();
    if manifest {
        let runtime =
            crate::runtime::start(settings, crate::runtime::Migrations::Ignore).await.unwrap();
        let storage = runtime.modules.api::<dyn Storage>().unwrap();
        let body: autoxide_kernel::unstable::storage::ByteStream =
            Box::pin(futures_util::stream::once(async { Ok(bytes::Bytes::from_static(b"{}")) }));
        storage.put(&format!("{prefix}backup.json"), body).await.unwrap();
        runtime.database.close().await.unwrap();
    }
    id
}

fn hours_ago(hours: i64) -> Timestamp {
    Timestamp::from_unix_seconds(Timestamp::now().as_unix_seconds() - hours * 3600).unwrap()
}

async fn pinned(control: &Database, id: uuid::Uuid) -> bool {
    let select = Query::select()
        .column(Alias::new("pinned_until"))
        .from(Alias::new("kernel_backups"))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let row = control.read().query_one(&select).await.unwrap().unwrap();
    let until: Option<Timestamp> = row.try_get("", "pinned_until").unwrap();
    until.is_some_and(|until| until > Timestamp::now())
}

/// `--backup recent` một khách: bản quá cũ thì từ chối (cả `--dry-run`); bản có dòng mà mất file thì từ chối; có bản tốt
/// thì nâng không sao lưu, bản đó được ghim (lượt định kỳ sau không xoá nó), báo cáo chỉ đúng thư mục trong kho file.
#[tokio::test]
async fn sao_luu_gan_day() {
    TestDatabase::run(async |test| {
        let dir = scratch("recent");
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
        let recent = Arguments { backup: Some(BackupMode::Recent), ..Arguments::default() };

        scheduled_backup(&database, settings(test.url(), &dir), "main", hours_ago(48), true).await;
        for dry_run in [true, false] {
            let refused = upgrade(test, &dir, &Arguments { dry_run, ..recent.clone() }).await;
            assert_eq!(refused.outcome, Outcome::Refused, "{refused:?}");
            let message = refused.message.clone().unwrap_or_default();
            assert!(
                message.contains("no good scheduled backup newer than 24 hour(s) of: main"),
                "{message}"
            );
        }
        let with_dir =
            upgrade(test, &dir, &Arguments { backup_dir: Some(dir.join("x")), ..recent.clone() })
                .await;
        assert_eq!(with_dir.outcome, Outcome::Refused, "{with_dir:?}");
        let planned = upgrade(
            test,
            &dir,
            &Arguments { dry_run: true, backup_max_age_hours: Some(72), ..recent.clone() },
        )
        .await;
        assert_eq!(planned.outcome, Outcome::Planned, "{planned:?}");

        // Dòng `succeeded` mà file đã mất: không phải đường lui.
        scheduled_backup(&database, settings(test.url(), &dir), "main", hours_ago(1), false).await;
        let lost = upgrade(test, &dir, &recent).await;
        assert_eq!(lost.outcome, Outcome::Refused, "{lost:?}");
        assert!(lost.message.clone().unwrap_or_default().contains("files are gone"), "{lost:?}");

        let good =
            scheduled_backup(&database, settings(test.url(), &dir), "main", Timestamp::now(), true)
                .await;
        let report = upgrade(test, &dir, &recent).await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        assert_eq!(report.backup, None, "không sao lưu thêm");
        assert_eq!(report.recent_backups.len(), 1);
        assert_eq!(report.recent_backups[0].id, good.to_string());
        assert_eq!(report.recent_backups[0].storage_prefix, format!("kernel/backups/main/{good}/"));
        assert!(pinned(&database, good).await, "bản được dựa vào phải được ghim");
        assert!(report.rollback.iter().any(|step| step.contains("recent_backups")), "{report:?}");
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["recent_backups"][0]["database"], "main");
        database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// `--backup recent` nhiều khách: placement còn chờ mà thiếu bản định kỳ thì từ chối, nêu tên nó; đủ thì nâng, ghim cả hai.
#[tokio::test]
async fn sao_luu_gan_day_nhieu_khach() {
    TestDatabase::run(async |test| {
        let dir = scratch("recent-multi");
        let setup = multi(test, &dir, &["p1"], false).await;
        setup.behind(test.url(), &dir, 1).await;
        setup.behind(&setup.urls[0], &dir, 1).await;
        let recent = Arguments { backup: Some(BackupMode::Recent), ..Arguments::default() };
        let main = scheduled_backup(
            &setup.database,
            settings_in(test.url(), &dir, "multi"),
            "main",
            Timestamp::now(),
            true,
        )
        .await;
        let refused = upgrade_in(test, &dir, &recent, "multi").await;
        assert_eq!(refused.outcome, Outcome::Refused, "{refused:?}");
        let message = refused.message.clone().unwrap_or_default();
        assert!(message.ends_with("of: p1; nothing was migrated. Wait for the next scheduled backup (AUTOXIDE_BACKUP_INTERVAL_HOURS), raise `--backup-max-age-hours`, or take a backup now (drop `--backup recent`)"), "{message}");

        let p1 = scheduled_backup(
            &setup.database,
            settings_in(test.url(), &dir, "multi"),
            "p1",
            Timestamp::now(),
            true,
        )
        .await;
        let report = upgrade_in(test, &dir, &recent, "multi").await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        assert_eq!(report.recent_backups.len(), 2, "{report:?}");
        assert!(pinned(&setup.database, main).await);
        assert!(pinned(&setup.database, p1).await);
        setup.database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Lượt `placements` do API xếp (còn `pending`) lúc nâng cấp: lượt `upgrade` nhận nó (đổi loại) thay vì báo `busy` sau
/// khi đã migrate database chính.
#[tokio::test]
async fn nhan_luot_placements_dang_cho() {
    TestDatabase::run(async |test| {
        let dir = scratch("adopt");
        let setup = multi(test, &dir, &["p1"], false).await;
        setup.behind(test.url(), &dir, 1).await;
        setup.behind(&setup.urls[0], &dir, 1).await;
        let id = uuid::Uuid::now_v7();
        let at = Timestamp::now();
        let insert = Query::insert()
            .into_table(Alias::new("kernel_migration_runs"))
            .columns(
                ["id", "status", "result", "created_at", "updated_at", "active_key", "kind"]
                    .map(Alias::new),
            )
            .values_panic([
                id.into(),
                "pending".into(),
                "[]".into(),
                at.into(),
                at.into(),
                "active".into(),
                "placements".into(),
            ])
            .to_owned();
        setup.database.write().execute(&insert).await.unwrap();

        let arguments = Arguments { backup_dir: Some(dir.join("backup")), ..Arguments::default() };
        let report = upgrade_in(test, &dir, &arguments, "multi").await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        let applied: Vec<(&str, usize)> =
            report.databases.iter().map(|entry| (entry.name.as_str(), entry.applied)).collect();
        assert_eq!(applied, [("main", 1), ("p1", 1)]);
        let select = Query::select()
            .columns(["kind", "status", "to_version"].map(Alias::new))
            .from(Alias::new("kernel_migration_runs"))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        let row = setup.database.read().query_one(&select).await.unwrap().unwrap();
        assert_eq!(row.try_get::<String>("", "kind").unwrap(), "upgrade");
        assert_eq!(row.try_get::<String>("", "status").unwrap(), "done");
        assert_eq!(
            row.try_get::<Option<String>>("", "to_version").unwrap().as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        setup.database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Bảng tương thích áp cho từng placement: placement còn ở bản cũ mà chưa xác nhận bước tay thì từ chối, nêu tên nó,
/// không đổi gì — kể cả `--no-backup`; xác nhận rồi thì nâng.
#[tokio::test]
async fn bang_tuong_thich_tung_placement() {
    TestDatabase::run(async |test| {
        let dir = scratch("per-placement");
        let setup = multi(test, &dir, &["p1"], false).await;
        // Gỡ tới hết bước cuối của bản phát hành gần nhất: placement như bản cũ hơn bản đang chạy (module `audit` đã
        // cài mà thiếu một bước của bản đó).
        let removed = setup.behind_release(&setup.urls[0], &dir).await;
        let steps = [ManualStep {
            id: "test-step",
            since: env!("CARGO_PKG_VERSION"),
            summary: "Do the test step.",
        }];
        let run = async |arguments: Arguments| {
            let url = test.url().to_owned();
            let reload_dir = dir.clone();
            execute_with(
                &arguments,
                settings_in(&url, &dir, "multi"),
                move || Ok(settings_in(&url, &reload_dir, "multi")),
                &steps,
            )
            .await
            .unwrap()
        };
        let refused = run(Arguments { no_backup: true, ..Arguments::default() }).await;
        assert_eq!(refused.outcome, Outcome::Refused, "{refused:?}");
        let message = refused.message.clone().unwrap_or_default();
        assert!(message.starts_with("placement `p1`:"), "{message}");
        assert!(message.contains("test-step"), "{message}");
        let done = run(Arguments {
            no_backup: true,
            confirm: vec!["test-step".to_owned()],
            ..Arguments::default()
        })
        .await;
        assert_eq!(done.outcome, Outcome::Done, "{done:?}");
        assert_eq!(done.databases[1].applied, removed as usize, "{done:?}");
        setup.database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Hai placement trỏ cùng một database thật: `--parallel` không migrate chúng cùng lúc (cùng làn, nối tiếp) — một bên áp
/// dụng, bên kia thấy đã đủ.
#[tokio::test]
async fn placement_cung_database_chay_noi_tiep() {
    TestDatabase::run(async |test| {
        let dir = scratch("same-database");
        let setup = multi(test, &dir, &["p1", "p2"], true).await;
        setup.behind(test.url(), &dir, 1).await;
        setup.behind(&setup.urls[0], &dir, 1).await;
        let arguments = Arguments { no_backup: true, parallel: Some(4), ..Arguments::default() };
        let report = upgrade_in(test, &dir, &arguments, "multi").await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        assert!(report.databases.iter().all(|entry| entry.error.is_none()), "{report:?}");
        let placements: usize = report.databases[1..].iter().map(|entry| entry.applied).sum();
        assert_eq!(placements, 1, "{report:?}");
        setup.database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Chế độ `multi`, placement `p1` có bẫy: mọi lần nâng kết thúc `partial` (database chính nâng được, `p1` hỏng).
async fn trap_with_failing_placement(test: &TestDatabase, dir: &std::path::Path) {
    let dir = dir.to_path_buf();
    let setup = trap_settings(test.url(), &dir, "multi");
    let database = Database::connect(&setup.config.database).await.unwrap();
    let migrator = setup.modules.migrator().unwrap();
    migrator.up(&database).await.unwrap();
    let registry = autoxide_host::tenancy::registry(
        database.clone(),
        setup.config.database.clone(),
        setup.config.tenancy.clone(),
    );
    let placements = autoxide_host::tenancy::placements(&setup.modules, &registry).unwrap();
    let url = test.extra_database().await.unwrap();
    placements
        .add(autoxide_host::tenancy::NewPlacement::new(
            "p1",
            autoxide_kernel::unstable::tenancy::PlacementKind::Shared,
            url.parse().unwrap(),
        ))
        .await
        .unwrap();
    placements.up_all().await.unwrap();
    prepare_trap(&database, &migrator, false).await;
    let p1 = Database::connect(&trap_settings(&url, &dir, "multi").config.database).await.unwrap();
    prepare_trap(&p1, &migrator, true).await;
    p1.close().await.unwrap();
    database.close().await.unwrap();
}

/// Chạy lại sau `partial`: bản đi lấy từ lượt dở (không phải từ database chính đã nâng), và báo cáo nêu bản sao lưu của
/// lần chạy đầu làm đường lui.
#[tokio::test]
async fn chay_lai_sau_partial_giu_ban_di_va_ban_sao_luu() {
    TestDatabase::run(async |test| {
        let dir = scratch("rerun");
        trap_with_failing_placement(test, &dir).await;

        let run = async |arguments: Arguments| {
            let url = test.url().to_owned();
            let reload_dir = dir.clone();
            execute(&arguments, trap_settings(&url, &dir, "multi"), move || {
                Ok(trap_settings(&url, &reload_dir, "multi"))
            })
            .await
            .unwrap()
        };
        let backup = dir.join("first-backup");
        let first =
            run(Arguments { backup_dir: Some(backup.clone()), ..Arguments::default() }).await;
        assert_eq!(first.outcome, Outcome::Partial, "{first:?}");
        // Chạy lại CÓ sao lưu (mặc định): bản sao lưu mới có database chính đã ở bản mới, nên đường lui vẫn là bản của
        // lần đầu — cả ở lần chạy lại thứ hai (sổ lượt không bị bản mới đè).
        let expected = std::path::absolute(&backup).unwrap().display().to_string();
        for (round, name) in ["second-backup", "third-backup"].into_iter().enumerate() {
            let again =
                run(Arguments { backup_dir: Some(dir.join(name)), ..Arguments::default() }).await;
            assert_eq!(again.outcome, Outcome::Partial, "round {round}: {again:?}");
            assert_eq!(again.from, first.from, "bản đi của lượt dở");
            assert_eq!(again.earlier_backup.as_deref(), Some(expected.as_str()), "{again:?}");
            let restore: Vec<&String> =
                again.rollback.iter().filter(|step| step.contains("restore")).collect();
            assert!(
                restore.iter().all(|step| step.contains(&expected) && !step.contains(name)),
                "{again:?}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Lần đầu `--no-backup` kết thúc `partial`, lần chạy lại có sao lưu: bản sao lưu đó có database chính đã ở bản mới, nên
/// đường lui KHÔNG bao giờ nêu nó như bản trước nâng cấp, và sổ lượt không ghi nó làm bản của lần nâng này.
#[tokio::test]
async fn chay_lai_sau_lan_dau_khong_sao_luu_khong_nhan_ban_moi_la_ban_truoc() {
    TestDatabase::run(async |test| {
        let dir = scratch("rerun-no-backup");
        trap_with_failing_placement(test, &dir).await;
        let run = async |arguments: Arguments| {
            let url = test.url().to_owned();
            let reload_dir = dir.clone();
            execute(&arguments, trap_settings(&url, &dir, "multi"), move || {
                Ok(trap_settings(&url, &reload_dir, "multi"))
            })
            .await
            .unwrap()
        };
        let first = run(Arguments { no_backup: true, ..Arguments::default() }).await;
        assert_eq!(first.outcome, Outcome::Partial, "{first:?}");
        let backup = dir.join("rerun-backup");
        for _ in 0..2 {
            let again =
                run(Arguments { backup_dir: Some(backup.clone()), ..Arguments::default() }).await;
            assert_eq!(again.outcome, Outcome::Partial, "{again:?}");
            assert!(again.continues_earlier, "{again:?}");
            assert_eq!(again.earlier_backup, None, "{again:?}");
            assert!(
                again
                    .rollback
                    .iter()
                    .any(|step| step.contains("No backup from before this upgrade is on record")),
                "{again:?}"
            );
            assert!(
                again.rollback.iter().all(|step| !step.contains("autoxide restore")),
                "không bao giờ bảo khôi phục bản của lần chạy lại: {again:?}"
            );
            let _ = std::fs::remove_dir_all(&backup);
        }
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Tiến trình của lần đầu bị giết giữa pha placement (SIGKILL, hết bộ nhớ): lượt `upgrade` còn `running`. Lần chạy lại
/// vẫn nhận nó là lần nâng dở — bản đi và bản sao lưu của lần đầu, không bao giờ bản của lần chạy lại.
#[tokio::test]
async fn chay_lai_sau_khi_lan_dau_bi_giet_van_giu_ban_sao_luu_dau() {
    TestDatabase::run(async |test| {
        let dir = scratch("rerun-killed");
        trap_with_failing_placement(test, &dir).await;
        let run = async |arguments: Arguments| {
            let url = test.url().to_owned();
            let reload_dir = dir.clone();
            execute(&arguments, trap_settings(&url, &dir, "multi"), move || {
                Ok(trap_settings(&url, &reload_dir, "multi"))
            })
            .await
            .unwrap()
        };
        let backup = dir.join("first-backup");
        let first =
            run(Arguments { backup_dir: Some(backup.clone()), ..Arguments::default() }).await;
        assert_eq!(first.outcome, Outcome::Partial, "{first:?}");
        // Như tiến trình chết trước khi đóng lượt: dòng còn `running`, giữ chỗ `active`.
        let database = Database::connect(&trap_settings(test.url(), &dir, "multi").config.database)
            .await
            .unwrap();
        let update = Query::update()
            .table(Alias::new("kernel_migration_runs"))
            .value(Alias::new("status"), "running")
            .value(Alias::new("active_key"), "active")
            .and_where(Expr::col(Alias::new("kind")).eq("upgrade"))
            .to_owned();
        database.write().execute(&update).await.unwrap();
        database.close().await.unwrap();

        let again =
            run(Arguments { backup_dir: Some(dir.join("second-backup")), ..Arguments::default() })
                .await;
        assert_eq!(again.outcome, Outcome::Partial, "{again:?}");
        assert!(again.continues_earlier, "{again:?}");
        assert_eq!(again.from, first.from);
        let expected = std::path::absolute(&backup).unwrap().display().to_string();
        assert_eq!(again.earlier_backup.as_deref(), Some(expected.as_str()), "{again:?}");
        assert!(
            again
                .rollback
                .iter()
                .filter(|step| step.contains("restore"))
                .all(|step| step.contains(&expected)),
            "{again:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}
