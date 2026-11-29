//! `autoxide upgrade` trên cả SQLite và Postgres (bước 71 G3).

use autoxide_kernel::config::ConfigSource;
use autoxide_kernel::database::Database;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait as _;

use super::*;

fn settings(database_url: &str, dir: &std::path::Path) -> Settings {
    settings_in(database_url, dir, "single")
}

fn settings_in(database_url: &str, dir: &std::path::Path, mode: &str) -> Settings {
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
    crate::settings::read(&source).unwrap()
}

async fn upgrade(test: &TestDatabase, dir: &std::path::Path, arguments: &Arguments) -> Report {
    upgrade_in(test, dir, arguments, "single").await
}

async fn upgrade_in(
    test: &TestDatabase,
    dir: &std::path::Path,
    arguments: &Arguments,
    mode: &'static str,
) -> Report {
    let url = test.url().to_owned();
    let reload_dir = dir.to_path_buf();
    execute(arguments, settings_in(&url, dir, mode), move || {
        Ok(settings_in(&url, &reload_dir, mode))
    })
    .await
    .unwrap()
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
        assert!(report.databases[0].applied > 100, "{report:?}");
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
        // Lùi migration mới nhất của `kernel`: như database của một bản trước.
        migrator.down(&database, "kernel", 1).await.unwrap();
        database.close().await.unwrap();

        let planned =
            upgrade(test, &dir, &Arguments { dry_run: true, ..Arguments::default() }).await;
        assert_eq!(planned.outcome, Outcome::Planned, "{planned:?}");
        assert_eq!(planned.databases[0].pending, 1);
        assert_eq!(planned.backup, None);
        let again = upgrade(test, &dir, &Arguments { dry_run: true, ..Arguments::default() }).await;
        assert_eq!(again.databases[0].pending, 1, "dry run không đổi gì");

        let backup = dir.join("backup");
        let report = upgrade(
            test,
            &dir,
            &Arguments { backup_dir: Some(backup.clone()), ..Arguments::default() },
        )
        .await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        assert_eq!(report.databases[0].applied, 1);
        assert!(backup.join("backup.json").is_file(), "đã sao lưu trước khi migrate");
        assert_eq!(report.backup.as_deref(), Some(backup.display().to_string().as_str()));
        assert!(report.rollback.iter().any(|step| step.contains("autoxide restore")));
        if let Some(from) = &report.from {
            assert!(report.rollback[0].contains(&format!("rollback --to {from}")), "{report:?}");
        }
        let json = serde_json::to_value(&report).unwrap();
        for field in ["outcome", "from", "to", "backup", "databases", "doctor_failed", "rollback"] {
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

/// Nhiều khách, một khách có database riêng (placement) ở bản trước: `--dry-run` không đổi trạng thái placement
/// (máy chủ bản cũ vẫn phục vụ khách); chạy thật sao lưu cả placement, nâng `main` rồi `p1`. Placement trống (địa chỉ
/// sai, volume chưa gắn) thì từ chối khi có sao lưu.
#[tokio::test]
async fn nhieu_khach_nang_ca_placement() {
    TestDatabase::run(async |test| {
        let dir = scratch("multi");
        let first = upgrade_in(test, &dir, &Arguments::default(), "multi").await;
        assert_eq!(first.outcome, Outcome::Done, "{first:?}");

        let setup = settings_in(test.url(), &dir, "multi");
        let database = Database::connect(&setup.config.database).await.unwrap();
        let registry = DatabaseRegistry::new(
            database.clone(),
            setup.config.database.clone(),
            setup.config.tenancy.clone(),
        );
        let placements = setup.modules.placements(&registry).unwrap();
        let add = async |name: &str| {
            let url = test.extra_database().await.unwrap();
            placements
                .add(autoxide_kernel::tenancy::NewPlacement::new(
                    name,
                    autoxide_kernel::tenancy::PlacementKind::Shared,
                    url.parse().unwrap(),
                ))
                .await
                .unwrap();
            url
        };
        let p1 = add("p1").await;
        placements.up_all().await.unwrap();
        // Cả hai như ở bản trước: thiếu migration mới nhất của `kernel`.
        let migrator = setup.modules.migrator().unwrap();
        let p1_database =
            Database::connect(&settings_in(&p1, &dir, "multi").config.database).await.unwrap();
        for target in [&database, &p1_database] {
            migrator.down(target, "kernel", 1).await.unwrap();
        }
        let state = async || {
            let listed = placements.list().await.unwrap();
            listed.into_iter().find(|found| found.name == "p1").unwrap().schema_state
        };
        let before = state().await;

        let planned =
            upgrade_in(test, &dir, &Arguments { dry_run: true, ..Arguments::default() }, "multi")
                .await;
        assert_eq!(planned.outcome, Outcome::Planned, "{planned:?}");
        let pending: Vec<(&str, usize)> =
            planned.databases.iter().map(|entry| (entry.name.as_str(), entry.pending)).collect();
        assert_eq!(pending, [("main", 1), ("p1", 1)]);
        assert_eq!(state().await, before, "dry run không ghi trạng thái placement");

        let backup = dir.join("backup");
        let arguments = Arguments { backup_dir: Some(backup.clone()), ..Arguments::default() };
        let report = upgrade_in(test, &dir, &arguments, "multi").await;
        assert_eq!(report.outcome, Outcome::Done, "{report:?}");
        let applied: Vec<(&str, usize)> =
            report.databases.iter().map(|entry| (entry.name.as_str(), entry.applied)).collect();
        assert_eq!(applied, [("main", 1), ("p1", 1)]);
        assert!(backup.join("backup.json").is_file());
        assert!(backup.join("placements/p1/backup.json").is_file(), "sao lưu cả placement");
        assert_eq!(state().await, "ready");

        // Placement trống: từ chối, không migrate gì (kể cả `main`).
        add("p2").await;
        migrator.down(&database, "kernel", 1).await.unwrap();
        let refused = upgrade_in(test, &dir, &Arguments::default(), "multi").await;
        assert_eq!(refused.outcome, Outcome::Refused, "{refused:?}");
        let message = refused.message.clone().unwrap_or_default();
        assert!(message.contains("placement `p2` has no Autoxide tables"), "{message}");
        assert!(!message.contains("://"), "{message}");
        assert_eq!(refused.databases[0].pending, 1, "main chưa bị đổi");
        assert_eq!(refused.exit_code(), ExitCode::from(EXIT_FAILURE));
        p1_database.close().await.unwrap();
        database.close().await.unwrap();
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
        migrator.down(&database, "kernel", 1).await.unwrap();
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
        assert_eq!(again.databases[0].pending, 1, "chưa migrate gì");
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
    ] {
        assert!(!clean(leaking).contains("db"), "{leaking}");
    }
}

#[test]
fn ma_thoat() {
    let code = |outcome| Report::new(outcome, None).exit_code();
    assert_eq!(code(Outcome::Done), ExitCode::SUCCESS);
    assert_eq!(code(Outcome::UpToDate), ExitCode::SUCCESS);
    assert_eq!(code(Outcome::Planned), ExitCode::SUCCESS);
    assert_eq!(code(Outcome::Partial), ExitCode::from(EXIT_PARTIAL));
    assert_eq!(code(Outcome::Failed), ExitCode::from(EXIT_FAILURE));
    assert_eq!(code(Outcome::Refused), ExitCode::from(EXIT_FAILURE));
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
