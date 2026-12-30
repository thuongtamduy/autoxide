//! Ca lỗi tìm thấy khi rà lệnh `upgrade`, trên cả SQLite và Postgres.

use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::Storage;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};

use super::*;

/// Gỡ ở `database` các bước cuối của `audit`, tới hết bước mới nhất ĐÃ PHÁT HÀNH (bảng `migration-releases.json`):
/// database như bản phát hành trước. Bước chưa phát hành phía sau cũng gỡ (không viết cứng số bước: thêm migration cho
/// `audit` không làm hỏng test). Trả số bước đã gỡ.
async fn behind_release(
    database: &Database,
    migrator: &autoxide_kernel::unstable::migration::Migrator,
) -> usize {
    let table = crate::releases::MigrationReleases::embedded().unwrap();
    let latest = table.releases().last().unwrap().clone();
    let steps: Vec<String> = migrator
        .names()
        .into_iter()
        .filter_map(|name| name.strip_prefix("audit/").map(str::to_owned))
        .collect();
    let released = steps.iter().rposition(|name| table.in_release(&latest, "audit", name)).unwrap();
    let count = steps.len() - released;
    migrator.down(database, "audit", u32::try_from(count).unwrap()).await.unwrap();
    count
}

/// Một dòng `kernel_backups` tốt, xong lúc `at`, kèm (nếu `manifest`) file `backup.json` trong kho file.
async fn scheduled_backup(
    control: &Database,
    settings: Settings,
    at: Timestamp,
    manifest: bool,
) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    let prefix = format!("kernel/backups/main/{id}/");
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
            "main".into(),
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
        let body: autoxide_kernel::stream::ByteStream =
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

/// `--backup recent`: bản quá cũ thì từ chối (cả `--dry-run`); bản có dòng mà mất file thì từ chối; có bản tốt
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

        scheduled_backup(&database, settings(test.url(), &dir), hours_ago(48), true).await;
        for dry_run in [true, false] {
            let refused = upgrade(test, &dir, &Arguments { dry_run, ..recent.clone() }).await;
            assert_eq!(refused.outcome, Outcome::Refused, "{refused:?}");
            let message = refused.message.clone().unwrap_or_default();
            assert!(
                message.contains("no good scheduled backup newer than 24 hour(s);"),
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
        scheduled_backup(&database, settings(test.url(), &dir), hours_ago(1), false).await;
        let lost = upgrade(test, &dir, &recent).await;
        assert_eq!(lost.outcome, Outcome::Refused, "{lost:?}");
        assert!(lost.message.clone().unwrap_or_default().contains("files are gone"), "{lost:?}");

        let good =
            scheduled_backup(&database, settings(test.url(), &dir), Timestamp::now(), true).await;
        let report = upgrade(test, &dir, &recent).await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        assert_eq!(report.backup, None, "không sao lưu thêm");
        let used = report.recent_backup.as_ref().unwrap();
        assert_eq!(used.id, good);
        assert_eq!(used.storage_prefix, format!("kernel/backups/main/{good}/"));
        assert!(pinned(&database, good).await, "bản được dựa vào phải được ghim");
        assert!(report.rollback.iter().any(|step| step.contains("recent_backup")), "{report:?}");
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["recent_backup"]["id"], good.to_string());
        database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Bảng tương thích: database ở bản cũ mà chưa xác nhận bước tay thì từ chối, không đổi gì — kể cả `--no-backup`; xác
/// nhận rồi thì nâng.
#[tokio::test]
async fn bang_tuong_thich_doi_xac_nhan_buoc_tay() {
    TestDatabase::run(async |test| {
        let dir = scratch("manual-step");
        let setup = settings(test.url(), &dir);
        let migrator = setup.modules.migrator().unwrap();
        autoxide_testkit::prepare_from_template(&setup.config.database, &migrator).await;
        let database = Database::connect(&setup.config.database).await.unwrap();
        migrator.up(&database).await.unwrap();
        let removed = behind_release(&database, &migrator).await;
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
                settings(&url, &dir),
                move || Ok(settings(&url, &reload_dir)),
                &steps,
            )
            .await
            .unwrap()
        };
        let refused = run(Arguments { no_backup: true, ..Arguments::default() }).await;
        assert_eq!(refused.outcome, Outcome::Refused, "{refused:?}");
        let message = refused.message.clone().unwrap_or_default();
        assert!(message.contains("test-step"), "{message}");
        assert_eq!(migrator.pending(&database).await.unwrap().len(), removed, "chưa migrate gì");
        let done = run(Arguments {
            no_backup: true,
            confirm: vec!["test-step".to_owned()],
            ..Arguments::default()
        })
        .await;
        assert_eq!(done.outcome, Outcome::Done, "{done:?}");
        assert_eq!(done.applied, removed, "{done:?}");
        database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Lần đầu hỏng giữa chừng: báo cáo nêu bản sao lưu vừa làm làm đường lui. Sửa nguyên nhân rồi chạy lại thì nâng nốt,
/// và bản sao lưu của lần đầu còn nguyên (lần sau không ghi đè nó).
#[tokio::test]
async fn chay_lai_sau_khi_hong() {
    TestDatabase::run(async |test| {
        let dir = scratch("rerun");
        let setup = trap_settings(test.url(), &dir, "single");
        let migrator = setup.modules.migrator().unwrap();
        let database = Database::connect(&setup.config.database).await.unwrap();
        prepare_trap(&database, &migrator, true).await;

        let backup = dir.join("first-backup");
        let with_backup = |directory: std::path::PathBuf| Arguments {
            backup_dir: Some(directory),
            ..Arguments::default()
        };
        let first = trap_upgrade(test, &dir, &with_backup(backup.clone()), "single").await;
        assert_eq!(first.outcome, Outcome::Failed, "{first:?}");
        let message = first.message.clone().unwrap_or_default();
        assert!(message.contains("deliberate failure"), "{message}");
        assert!(message.contains("`--no-backup` skips that"), "{message}");
        let expected = std::path::absolute(&backup).unwrap().display().to_string();
        assert_eq!(first.backup.as_deref(), Some(expected.as_str()));
        assert!(
            first.rollback.iter().any(|step| step.contains(&format!("restore {expected}"))),
            "{first:?}"
        );
        // Chạy lại vào đúng thư mục đó: từ chối, không ghi đè bản sao lưu.
        let taken = trap_upgrade(test, &dir, &with_backup(backup.clone()), "single").await;
        assert_eq!(taken.outcome, Outcome::Refused, "{taken:?}");

        database.write().execute_unprepared("DROP TABLE trap_block").await.unwrap();
        let again =
            trap_upgrade(test, &dir, &with_backup(dir.join("second-backup")), "single").await;
        assert_eq!(again.outcome, Outcome::Done, "{again:?}");
        assert_eq!(again.applied, 1, "{again:?}");
        assert_eq!(again.from, first.from);
        assert!(migrator.pending(&database).await.unwrap().is_empty());
        assert!(backup.join("backup.json").is_file());
        database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

/// Database còn thứ chỉ bản 0.9 xử lý được: `--dry-run` nói ngay, chạy thật từ chối trước khi sao lưu, không đổi gì và
/// không chỉ đường quay về.
#[tokio::test]
async fn migration_tu_choi_thi_bao_truoc_khi_sao_luu() {
    TestDatabase::run(async |test| {
        let dir = scratch("left-over");
        let setup = settings(test.url(), &dir);
        let migrator = setup.modules.migrator().unwrap();
        autoxide_testkit::prepare_from_template(&setup.config.database, &migrator).await;
        let database = Database::connect(&setup.config.database).await.unwrap();
        migrator.up(&database).await.unwrap();
        let auth: Vec<String> =
            migrator.names().into_iter().filter(|name| name.starts_with("auth/")).collect();
        let first = auth.iter().position(|name| name == "auth/m0019_flat_tenants").unwrap();
        let count = auth.len() - first;
        migrator.down(&database, "auth", u32::try_from(count).unwrap()).await.unwrap();
        database
            .write()
            .execute_unprepared(
                "INSERT INTO auth_tenant_guardrails \
                 (id, tenant_id, set_by_tenant_id, max_permissions, updated_by, updated_at) \
                 SELECT id, id, id, '[]', id, created_at FROM kernel_tenants",
            )
            .await
            .unwrap();

        let backup = dir.join("backup");
        for dry_run in [true, false] {
            let backup_dir = Some(backup.clone());
            let arguments = Arguments { dry_run, backup_dir, ..Arguments::default() };
            let report = upgrade(test, &dir, &arguments).await;
            assert_eq!(report.outcome, Outcome::Refused, "{report:?}");
            let message = report.message.clone().unwrap_or_default();
            assert!(message.contains("DELETE /api/v1/auth/guardrails/"), "{message}");
            assert!(!message.contains("Retry later"), "{message}");
            assert!(report.rollback.is_empty() && report.backup.is_none(), "{report:?}");
            assert!(!backup.exists(), "không sao lưu cho lần nâng sẽ bị từ chối");
            assert_eq!(migrator.pending(&database).await.unwrap().len(), count);
        }
        database.close().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}
