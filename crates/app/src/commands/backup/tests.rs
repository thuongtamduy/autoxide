//! Test của `autoxide backup` / `restore` trên cả SQLite và Postgres.
use super::*;
use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_testkit::TestDatabase;
use futures_util::{StreamExt as _, TryStreamExt as _};
use serde_json::Value;

/// Thư mục tạm của một bài test, xoá khi xong.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("autoxide-backup-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn settings(database_url: &str, files: &Path) -> Settings {
    let files = files.display().to_string();
    let source = ConfigSource::from_pairs([
        ("DATABASE_URL", database_url),
        ("AUTOXIDE_FILES_DIR", files.as_str()),
    ]);
    crate::settings::read(&source).unwrap()
}

/// Chạy từng câu SQL trên database `url` (sửa một bản backup cho bài test).
async fn sql(url: &str, statements: &[&str]) {
    let connection = sea_orm::Database::connect(url).await.unwrap();
    let backend = sea_orm::ConnectionTrait::get_database_backend(&connection);
    for text in statements {
        let statement = autoxide_kernel::database::statement(backend, *text, []);
        sea_orm::ConnectionTrait::execute_raw(&connection, statement).await.unwrap();
    }
    connection.close().await.unwrap();
}

fn admin(email: &str) -> NewAccount {
    NewAccount::new(email, "Admin")
        .password(Some("correct horse battery staple".to_owned()))
        .admin(true)
}

/// Database có một quản trị viên và hai file.
async fn seed(database_url: &str, files: &Path) {
    let settings = settings(database_url, files);
    autoxide_testkit::prepare_from_template(
        &settings.config.database,
        &settings.modules.migrator().unwrap(),
    )
    .await;
    let database = Database::connect(&settings.config.database).await.unwrap();
    settings.modules.migrator().unwrap().up(&database).await.unwrap();
    database.close().await.unwrap();
    let runtime = runtime::start(settings, Migrations::RequireApplied).await.unwrap();
    let accounts = runtime.modules.api::<dyn Accounts>().unwrap();
    accounts
        .create(&TenantContext::default_on(runtime.database.clone()), admin("root@example.com"))
        .await
        .unwrap();
    let storage = runtime.modules.api::<dyn Storage>().unwrap();
    for (key, text) in [("files/a", "first file"), ("files/b/c", "second file")] {
        let chunks = vec![Ok(bytes::Bytes::from(text))];
        storage.put(key, futures_util::stream::iter(chunks).boxed()).await.unwrap();
    }
    runtime.database.close().await.unwrap();
}

/// Dữ liệu đã về đủ: tài khoản có mặt (tạo lại thì trùng), file đúng nội dung.
async fn check(database_url: &str, files: &Path) {
    let runtime =
        runtime::start(settings(database_url, files), Migrations::RequireApplied).await.unwrap();
    let accounts = runtime.modules.api::<dyn Accounts>().unwrap();
    let duplicate = accounts
        .create(&TenantContext::default_on(runtime.database.clone()), admin("root@example.com"))
        .await
        .unwrap_err();
    assert_eq!(duplicate.code(), "auth.email_taken");
    let storage = runtime.modules.api::<dyn Storage>().unwrap();
    assert_eq!(storage.keys().await.unwrap(), ["files/a", "files/b/c"]);
    let file = storage.get("files/b/c").await.unwrap().unwrap();
    let chunks: Vec<bytes::Bytes> = file.content.try_collect().await.unwrap();
    assert_eq!(chunks.concat(), b"second file");
    runtime.database.close().await.unwrap();
}

/// Nguồn là database gate đang chọn; khôi phục vào một file SQLite mới.
/// Thư mục backup chỉ chủ của nó mở được.
#[cfg(unix)]
#[test]
fn thu_muc_backup_chi_chu_mo_duoc() {
    use std::os::unix::fs::PermissionsExt as _;
    let path = std::env::temp_dir().join(format!("autoxide-private-{}", uuid::Uuid::now_v7()));
    private_dir(&path.join("inner")).unwrap();
    let mode = std::fs::metadata(path.join("inner")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    std::fs::remove_dir_all(&path).unwrap();
}

/// Chế độ `multi` có placement riêng: không `--all` thì backup nói rõ database của placement không được chép;
/// `--all` chép nó vào `placements/<tên>/` (manifest chính ghi sau cùng, nêu tên nó). Phục hồi sau sự cố: database của
/// placement trống lại ở đúng URL, restore vào đúng tên. Bản backup không đúng database thì bị từ chối.
#[tokio::test]
async fn multi_backup_all_roi_restore_placement() {
    use autoxide_host::tenancy::NewPlacement;
    use autoxide_kernel::unstable::tenancy::{
        PlacementId, PlacementKind, TenancyConfig, TenancyMode,
    };
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let files = scratch.0.join("files");
        // `modules`: giá trị `AUTOXIDE_MODULES` (`all`: mọi module, như mặc định của test crate này; `official`:
        // `newsletter` tắt).
        let with_modules = |url: &str, modules: &str| {
            let files = files.display().to_string();
            let source = ConfigSource::from_pairs([
                ("DATABASE_URL", url),
                ("AUTOXIDE_FILES_DIR", files.as_str()),
                ("AUTOXIDE_TENANCY_MODE", "multi"),
                ("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123"),
                ("AUTOXIDE_MODULES", modules),
            ]);
            crate::settings::read(&source).unwrap()
        };
        let multi = |url: &str| with_modules(url, "all");
        // Pool của chính test (database chính, sổ placement) cũng cỡ lệnh: bản này chạy song song với test khác
        // trên một Postgres bận (từng đỏ vì "pool timed out" khi Postgres hết chỗ).
        let settings = crate::commands::command_pools(multi(test.url()));
        let database = Database::connect(&settings.config.database).await.unwrap();
        let single = autoxide_host::tenancy::registry(
            database.clone(),
            settings.config.database.clone(),
            autoxide_kernel::unstable::tenancy::TenancyConfig::default(),
        );
        assert_eq!(skipped_placements(Some(&single)).await.unwrap(), "");
        let registry = autoxide_host::tenancy::registry(
            database.clone(),
            settings.config.database.clone(),
            TenancyConfig::with_mode(TenancyMode::Multi),
        );
        let placements = autoxide_host::tenancy::placements(&settings.modules, &registry).unwrap();
        placements.up_all().await.unwrap();
        for name in ["eu-1", "eu-2"] {
            let url = test.extra_database().await.unwrap();
            let new = NewPlacement::new(name, PlacementKind::Dedicated, url.parse().unwrap());
            placements.add(new).await.unwrap();
        }
        placements.up_all().await.unwrap();
        let warning = skipped_placements(Some(&registry)).await.unwrap();
        assert!(warning.contains("`autoxide backup --all`"), "{warning}");

        let backup = scratch.0.join("backup");
        let report = run_backup(multi(test.url()), backup.clone(), true).await.unwrap();
        assert!(report.contains("Backed up placement eu-1: "), "{report}");
        let read = |path: &std::path::Path| -> Value {
            serde_json::from_str(&std::fs::read_to_string(path.join(MANIFEST)).unwrap()).unwrap()
        };
        let main = read(&backup);
        assert_eq!(main["placements"], serde_json::json!(["eu-1", "eu-2"]), "{main}");
        assert!(main["placement"].is_null(), "{main}");
        let eu1 = backup.join("placements/eu-1");
        let manifest = read(&eu1);
        assert_eq!(manifest["placement"]["name"], "eu-1", "{manifest}");
        assert!(!manifest["migrations"].as_array().unwrap().is_empty(), "{manifest}");

        // Database của eu-1 "mất": trống lại (mọi migration được gỡ), cùng URL.
        let id =
            placements.list().await.unwrap().into_iter().find(|p| p.name == "eu-1").unwrap().id;
        let eu1_database = registry.placement_database(PlacementId::from_uuid(id)).await.unwrap();
        let migrator = settings.modules.migrator().unwrap().keyed_on(&database);
        autoxide_host::migration::rollback(&migrator, &eu1_database, &|_, _| false).await.unwrap();

        let restore = |directory: PathBuf, name: &str| {
            crate::commands::backup_placements::restore_placement(
                multi(test.url()),
                directory,
                name.to_owned(),
            )
        };
        // Bản của eu-1 vào eu-2, bản chính vào một placement, bản của placement vào database chính: từ chối.
        let wrong = restore(eu1.clone(), "eu-2").await.unwrap_err();
        assert!(
            wrong.contains("the backup of placement `eu-1`, not of placement `eu-2`"),
            "{wrong}"
        );
        let wrong = run_restore(multi(test.url()), eu1.clone()).await.unwrap_err();
        assert!(wrong.contains("--placement eu-1"), "{wrong}");
        // Bản backup không chứa placement được hỏi: từ chối, nêu những placement nó có.
        let wrong = restore(backup.clone(), "eu-9").await.unwrap_err();
        assert!(
            wrong.contains("only these placements: eu-1, eu-2, not placement `eu-9`"),
            "{wrong}"
        );

        // Chép lỗi SAU khi đích đã được migrate (bản sao thiếu một bảng): đích được đưa về trống, placement giữ
        // `behind` — không bao giờ phục vụ lại một database dở.
        let broken = scratch.0.join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        for file in [MANIFEST, "database.sqlite"] {
            std::fs::copy(eu1.join(file), broken.join(file)).unwrap();
        }
        let manifest = read(&broken);
        let first = manifest["tables"][0]["table"].as_str().unwrap().to_owned();
        let broken_url = format!("sqlite://{}?mode=rw", broken.join("database.sqlite").display());
        sql(&broken_url, &[format!("DROP TABLE {first}").as_str()]).await;
        let failed = restore(broken, "eu-1").await.unwrap_err();
        assert!(failed.contains("was emptied again"), "{failed}");
        let states = migrator.status(&eu1_database).await.unwrap();
        assert!(states.iter().all(|state| !state.applied), "eu-1 must be empty again");
        placements.check().await.unwrap();
        let state =
            placements.list().await.unwrap().into_iter().find(|p| p.name == "eu-1").unwrap();
        assert_eq!(state.schema_state, "behind");

        let eu2_id =
            placements.list().await.unwrap().into_iter().find(|p| p.name == "eu-2").unwrap().id;
        let eu2 = registry.placement_database(PlacementId::from_uuid(eu2_id)).await.unwrap();
        let backend = sea_orm::ConnectionTrait::get_database_backend(eu2.write());
        let run = async |text: &str| {
            let statement = autoxide_kernel::database::statement(backend, text, []);
            sea_orm::ConnectionTrait::execute_raw(eu2.write(), statement).await.unwrap();
        };

        // Thư mục của bản backup chính (`--all`) cũng được: lấy `placements/eu-1/` của nó. `newsletter` tắt mà bản
        // backup có bảng của nó (chế độ "nghỉ"): bảng đó cũng được restore.
        let restored = crate::commands::backup_placements::restore_placement(
            with_modules(test.url(), "official"),
            backup.clone(),
            "eu-1".to_owned(),
        )
        .await
        .unwrap();
        assert!(restored.starts_with("Restored placement eu-1:"), "{restored}");
        let official = with_modules(test.url(), "official");
        let dormant = official.modules.dormant_installed(&eu1_database).await.unwrap();
        assert!(dormant.contains(&"newsletter"), "{dormant:?}");
        let state =
            placements.list().await.unwrap().into_iter().find(|p| p.name == "eu-1").unwrap();
        assert_eq!(state.schema_state, "ready");
        // Placement đã có bảng: từ chối.
        let again = restore(eu1, "eu-1").await.unwrap_err();
        assert!(again.contains("already has Autoxide tables"), "{again}");

        // `--all` khi `newsletter` tắt mà các placement có bảng của nó: bản backup của từng placement mang theo bảng đó.
        let dormant_backup = scratch.0.join("dormant");
        run_backup(official, dormant_backup.clone(), true).await.unwrap();
        let manifest = read(&dormant_backup.join("placements/eu-2"));
        assert!(manifest.to_string().contains("\"newsletter_lists\""), "{manifest}");

        // Một placement lỗi giữa chừng (database của nó do bản mới hơn migrate): lỗi, nêu placement, và thư mục
        // không có `backup.json` chính — restore không nhận nó là bản backup.
        run("INSERT INTO auth_migrations (version, applied_at) VALUES ('m9999_future', 0)").await;
        let partial = scratch.0.join("partial");
        let failed = run_backup(multi(test.url()), partial.clone(), true).await.unwrap_err();
        assert!(failed.contains("placement `eu-2`") && failed.contains("incomplete"), "{failed}");
        assert!(!partial.join(MANIFEST).exists());
        let refused = run_restore(multi(test.url()), partial).await.unwrap_err();
        assert!(refused.contains("is not a backup made by `autoxide backup`"), "{refused}");
        autoxide_host::tenancy::close_placements(&registry).await;
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Database đang ở bản cũ (thiếu migration mới nhất của `auth`): backup không đòi migrate trước, giữ đúng
/// schema nguồn (`backup.json` ghi đúng danh sách đã áp), và restore bằng chương trình này vẫn được.
#[tokio::test]
async fn backup_database_chua_migrate_giu_schema_nguon() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let files_a = scratch.0.join("files-a");
        seed(test.url(), &files_a).await;
        let migrator = settings(test.url(), &files_a).modules.migrator().unwrap();
        let database =
            Database::connect(&settings(test.url(), &files_a).config.database).await.unwrap();
        let reverted = migrator.down(&database, "auth", 1).await.unwrap();
        let missing = format!("auth/{}", reverted[0].name);
        database.close().await.unwrap();

        let backup = scratch.0.join("backup");
        let report =
            run_backup(settings(test.url(), &files_a), backup.clone(), false).await.unwrap();
        assert!(report.contains("1 migration(s) behind this program"), "{report}");
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(backup.join(MANIFEST)).unwrap()).unwrap();
        let listed: Vec<&str> =
            manifest["migrations"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(!listed.contains(&missing.as_str()), "{missing} must not be in the backup");
        assert_eq!(listed.len(), migrator.names().len() - 1);

        let restored = format!("sqlite://{}?mode=rwc", scratch.0.join("restored.sqlite").display());
        let files_b = scratch.0.join("files-b");
        run_restore(settings(&restored, &files_b), backup.clone()).await.unwrap();
        check(&restored, &files_b).await;

        // Bản cài này tắt `newsletter` mà bản backup có bảng của nó (chế độ "nghỉ"): restore mang theo bảng đó,
        // kể cả khi nguồn đi sau chương trình một migration.
        let official = scratch.0.join("official.sqlite");
        let official_url = format!("sqlite://{}?mode=rwc", official.display());
        let files_c = scratch.0.join("files-c").display().to_string();
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", official_url.as_str()),
            ("AUTOXIDE_FILES_DIR", files_c.as_str()),
            ("AUTOXIDE_MODULES", "official"),
        ]);
        let official_settings = crate::settings::read(&source).unwrap();
        let modules = official_settings.modules.migrator().unwrap();
        let dormant_modules = crate::settings::read(&source).unwrap().modules;
        run_restore(official_settings, backup.clone()).await.unwrap();
        let target =
            Database::connect(&settings(&official_url, &files_b).config.database).await.unwrap();
        let installed = dormant_modules.dormant_installed(&target).await.unwrap();
        assert!(installed.contains(&"newsletter"), "{installed:?}");
        assert!(modules.pending(&target).await.unwrap().is_empty());
        target.close().await.unwrap();

        // Database do một bản Autoxide MỚI hơn migrate (có migration chương trình này không biết): báo rõ.
        let database =
            Database::connect(&settings(test.url(), &files_a).config.database).await.unwrap();
        let backend = sea_orm::ConnectionTrait::get_database_backend(database.write());
        let future = autoxide_kernel::database::statement(
            backend,
            "INSERT INTO auth_migrations (version, applied_at) VALUES ($1, $2)",
            ["m9999_from_the_future".into(), 0i64.into()],
        );
        sea_orm::ConnectionTrait::execute_raw(database.write(), future).await.unwrap();
        database.close().await.unwrap();
        let newer = run_backup(settings(test.url(), &files_a), scratch.0.join("newer"), false)
            .await
            .unwrap_err();
        assert!(newer.contains("migrated by a newer Autoxide"), "{newer}");

        // Restore một bản backup do bản mới hơn làm: từ chối trước khi chạm database đích.
        let mut manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(backup.join(MANIFEST)).unwrap()).unwrap();
        manifest["migrations"]
            .as_array_mut()
            .unwrap()
            .push(Value::from("auth/m9999_from_the_future"));
        std::fs::write(backup.join(MANIFEST), manifest.to_string()).unwrap();
        let empty = format!("sqlite://{}?mode=rwc", scratch.0.join("empty.sqlite").display());
        let refused = run_restore(settings(&empty, &files_b), backup.clone()).await.unwrap_err();
        assert!(refused.contains("1 migration(s) this Autoxide"), "{refused}");
        assert!(refused.contains("auth/m9999_from_the_future"), "{refused}");

        // Module không có trong bản này: không có dòng nào thì bỏ qua được, có dữ liệu thì từ chối, nêu tên.
        manifest["migrations"].as_array_mut().unwrap().pop();
        manifest["migrations"].as_array_mut().unwrap().push(Value::from("unknown/m0001_x"));
        let tables = manifest["tables"].as_array_mut().unwrap();
        tables.push(serde_json::json!({"table": "unknown_things", "rows": 0}));
        let checked = super::super::backup_checks::open_checked(
            &settings(&empty, &files_b).modules,
            &migrator,
            &manifest,
            &backup,
            &scratch.0,
        )
        .await
        .unwrap();
        checked.0.close().await.unwrap();
        let last = manifest["tables"].as_array().unwrap().len() - 1;
        manifest["tables"][last]["rows"] = Value::from(3);
        std::fs::write(backup.join(MANIFEST), manifest.to_string()).unwrap();
        let refused = run_restore(settings(&empty, &files_b), backup.clone()).await.unwrap_err();
        assert!(refused.contains("modules this Autoxide does not have (unknown)"), "{refused}");
        let target = Database::connect(&settings(&empty, &files_b).config.database).await.unwrap();
        let states = migrator.status(&target).await.unwrap();
        assert!(states.iter().all(|state| !state.applied), "the target must stay untouched");
        target.close().await.unwrap();

        // Nguồn không có bảng nào của Autoxide (vd `DATABASE_URL` sai): không có bản backup "0 dòng".
        let nothing = run_backup(settings(&empty, &files_b), scratch.0.join("nothing"), false)
            .await
            .unwrap_err();
        assert!(nothing.contains("no Autoxide tables"), "{nothing}");
    })
    .await
    .unwrap();
}

#[test]
fn canh_bao_chi_khi_trong_container_va_cung_thiet_bi_voi_goc() {
    let dir = Path::new("/data/b");
    assert!(warn_unmounted(true, true, dir).is_some_and(|text| text.contains("/data/b")));
    assert!(warn_unmounted(true, false, dir).is_none());
    assert!(warn_unmounted(false, true, dir).is_none());
}

#[test]
fn loi_quyen_ghi_noi_cach_sua() {
    let error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    let text = describe_io(Path::new("/backups"), &error);
    assert!(text.contains("permission denied") && text.contains("chown 10001"), "{text}");
    assert!(!text.contains("os error"));
}

#[test]
fn duong_dan_bao_cao_la_tuyet_doi() {
    assert!(absolute(Path::new("backups/x")).is_absolute());
}

#[tokio::test]
async fn backup_roi_restore_vao_sqlite() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        seed(test.url(), &scratch.0.join("files-a")).await;
        let backup = scratch.0.join("backup");

        let report =
            run_backup(settings(test.url(), &scratch.0.join("files-a")), backup.clone(), false)
                .await
                .unwrap();
        assert!(report.starts_with("Backed up "), "{report}");
        assert!(report.contains(" and 2 files"), "{report}");

        let restored = format!("sqlite://{}?mode=rwc", scratch.0.join("restored.sqlite").display());
        let files = scratch.0.join("files-b");
        let report = run_restore(settings(&restored, &files), backup.clone()).await.unwrap();
        assert!(report.starts_with("Restored "), "{report}");
        check(&restored, &files).await;

        // Database đích đã có dữ liệu, hay thư mục backup đã có gì: từ chối.
        let again = run_restore(settings(&restored, &files), backup.clone()).await.unwrap_err();
        assert!(again.contains("restore into a new, empty database"), "{again}");
        let full = run_backup(settings(test.url(), &scratch.0.join("files-a")), backup, false)
            .await
            .unwrap_err();
        assert!(full.contains("is not empty"), "{full}");
    })
    .await
    .unwrap();
}

/// Nguồn là một file SQLite; khôi phục vào database gate đang chọn (lượt Postgres
/// của gate: SQLite → Postgres).
#[tokio::test]
async fn backup_tu_sqlite_restore_vao_database_cua_gate() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
        seed(&source, &scratch.0.join("files-a")).await;
        let backup = scratch.0.join("backup");
        run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone(), false)
            .await
            .unwrap();

        let files = scratch.0.join("files-b");
        run_restore(settings(test.url(), &files), backup.clone()).await.unwrap();

        check(test.url(), &files).await;
        // Bản backup bị cài symlink trỏ ra ngoài: từ chối, không đọc file đó.
        let tampered = scratch.0.join("tampered");
        std::fs::create_dir_all(&tampered).unwrap();
        for entry in ["backup.json", "database.sqlite"] {
            std::fs::copy(backup.join(entry), tampered.join(entry)).unwrap();
        }
        std::fs::create_dir_all(tampered.join("files/files")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", tampered.join("files/files/x")).unwrap();
        let target = format!("sqlite://{}?mode=rwc", scratch.0.join("t.sqlite").display());
        let refused = run_restore(settings(&target, &scratch.0.join("files-c")), tampered).await;
        assert!(refused.unwrap_err().contains("is a symbolic link"));
        // Chính thư mục `files` là symlink (trỏ ra ngoài bản backup), hay `database.sqlite` là symlink: từ chối
        // (rà core K4 — trước đây chỉ các mục bên trong `files/` được kiểm).
        let outside = scratch.0.join("outside");
        std::fs::create_dir_all(outside.join("files")).unwrap();
        std::fs::write(outside.join("files/x"), "x").unwrap();
        for linked in ["files", "database.sqlite"] {
            let tampered = scratch.0.join(format!("tampered-{linked}"));
            std::fs::create_dir_all(&tampered).unwrap();
            std::fs::copy(backup.join("backup.json"), tampered.join("backup.json")).unwrap();
            if linked == "files" {
                std::fs::copy(backup.join("database.sqlite"), tampered.join("database.sqlite"))
                    .unwrap();
                std::os::unix::fs::symlink(&outside, tampered.join("files")).unwrap();
            } else {
                std::os::unix::fs::symlink(
                    backup.join("database.sqlite"),
                    tampered.join("database.sqlite"),
                )
                .unwrap();
            }
            let target = format!(
                "sqlite://{}?mode=rwc",
                scratch.0.join(format!("t-{linked}.sqlite")).display()
            );
            let refused =
                run_restore(settings(&target, &scratch.0.join("files-d")), tampered).await;
            let error = refused.unwrap_err();
            assert!(error.contains("is a symbolic link"), "{linked}: {error}");
        }
        // `database.sqlite` là FIFO (không ai ghi vào): từ chối ngay, không treo chờ bên ghi.
        let tampered = scratch.0.join("tampered-fifo");
        std::fs::create_dir_all(&tampered).unwrap();
        std::fs::copy(backup.join("backup.json"), tampered.join("backup.json")).unwrap();
        // Cây `files/` đủ để qua bước đếm file; chỉ `database.sqlite` bị tráo.
        copy_tree(&backup.join("files"), &tampered.join("files"));
        let made = std::process::Command::new("mkfifo")
            .arg(tampered.join("database.sqlite"))
            .status()
            .unwrap();
        assert!(made.success());
        let target = format!("sqlite://{}?mode=rwc", scratch.0.join("t-fifo.sqlite").display());
        let refused = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            run_restore(settings(&target, &scratch.0.join("files-e")), tampered),
        )
        .await
        .expect("restore must not hang on a FIFO");
        let error = refused.unwrap_err();
        assert!(error.contains("not a regular file"), "{error}");
        // Thư mục không phải bản backup: báo rõ.
        let wrong = run_restore(settings(test.url(), &files), scratch.0.clone()).await;
        assert!(wrong.unwrap_err().contains("is not a backup made by `autoxide backup`"));
    })
    .await
    .unwrap();
}

/// Chép cả cây thư mục `from` vào `to`.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Restore hỏng SAU khi database đích đã được migrate (bản sao thiếu một bảng): đích được đưa về trống, nên chạy
/// lại với bản backup lành là được — không kẹt ở "already has Autoxide tables" (rà core K4).
#[tokio::test]
async fn restore_hong_giua_chung_dua_dich_ve_trong_chay_lai_duoc() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
        seed(&source, &scratch.0.join("files-a")).await;
        let backup = scratch.0.join("backup");
        run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone(), false)
            .await
            .unwrap();

        let broken = scratch.0.join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        for file in [MANIFEST, "database.sqlite"] {
            std::fs::copy(backup.join(file), broken.join(file)).unwrap();
        }
        // Đủ file của bản backup: chỉ database hỏng (thiếu bảng), mọi kiểm trước khi chạm đích đều qua.
        copy_tree(&backup.join(FILES_DIR), &broken.join(FILES_DIR));
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(broken.join(MANIFEST)).unwrap()).unwrap();
        let first = manifest["tables"][0]["table"].as_str().unwrap().to_owned();
        let broken_url = format!("sqlite://{}?mode=rw", broken.join("database.sqlite").display());
        sql(&broken_url, &[format!("DROP TABLE {first}").as_str()]).await;

        let files = scratch.0.join("files-b");
        let failed = run_restore(settings(test.url(), &files), broken).await.unwrap_err();
        assert!(failed.contains("was emptied again"), "{failed}");
        let target_settings = settings(test.url(), &files);
        let target = Database::connect(&target_settings.config.database).await.unwrap();
        let states = target_settings.modules.migrator().unwrap().status(&target).await.unwrap();
        target.close().await.unwrap();
        assert!(states.iter().all(|state| !state.applied), "the target must be empty again");

        run_restore(settings(test.url(), &files), backup).await.unwrap();
        check(test.url(), &files).await;
    })
    .await
    .unwrap();
}

/// Bản backup hỏng mà vẫn đủ số file: tên file kho không nhận, file bị cắt ngắn (tổng byte lệch `file_bytes`) —
/// từ chối khi đích còn nguyên; database chép thiếu dòng (lệch `rows` của manifest) — báo lỗi, đích về trống. Không
/// bao giờ báo "Restored" với dữ liệu hỏng (rà core K4 vòng 2).
#[tokio::test]
async fn ban_backup_hong_bi_tu_choi_khong_bao_restored() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
        seed(&source, &scratch.0.join("files-a")).await;
        let backup = scratch.0.join("backup");
        run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone(), false)
            .await
            .unwrap();
        let copy_of = |name: &str| {
            let copy = scratch.0.join(name);
            for file in [MANIFEST, "database.sqlite"] {
                std::fs::create_dir_all(&copy).unwrap();
                std::fs::copy(backup.join(file), copy.join(file)).unwrap();
            }
            copy_tree(&backup.join(FILES_DIR), &copy.join(FILES_DIR));
            copy
        };
        let target_is_empty = async || {
            let target = settings(test.url(), &scratch.0.join("files-t"));
            let database = Database::connect(&target.config.database).await.unwrap();
            let states = target.modules.migrator().unwrap().status(&database).await.unwrap();
            database.close().await.unwrap();
            states.iter().all(|state| !state.applied)
        };
        let restore = async |directory: PathBuf| {
            run_restore(settings(test.url(), &scratch.0.join("files-t")), directory)
                .await
                .unwrap_err()
        };

        // Tên file mà kho không nhận làm khoá (cùng số file: thay tên một file).
        let renamed = copy_of("renamed");
        std::fs::rename(renamed.join("files/files/a"), renamed.join("files/files/a b")).unwrap();
        let refused = restore(renamed).await;
        assert!(refused.contains("has no file or directory with that name"), "{refused}");
        assert!(target_is_empty().await, "refused before touching the target");

        // File bị cắt ngắn: cùng số file, khác tổng byte.
        let cut = copy_of("cut");
        std::fs::write(cut.join("files/files/a"), "f").unwrap();
        let refused = restore(cut).await;
        assert!(refused.contains("bytes of files"), "{refused}");
        assert!(target_is_empty().await, "refused before touching the target");

        // Database thiếu dòng: xoá một dòng của bảng có dữ liệu.
        let short = copy_of("short");
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(short.join(MANIFEST)).unwrap()).unwrap();
        let table = manifest["tables"]
            .as_array()
            .unwrap()
            .iter()
            // Không phải bảng khoá gốc: thiếu khoá gốc thì không gỡ được migration có khoá (`audit`) để đưa đích về
            // trống — tình huống khác, không phải điều bài này thử.
            .find(|table| {
                table["rows"].as_u64().unwrap_or_default() > 0 && table["table"] != "kernel_secrets"
            })
            .unwrap()["table"]
            .as_str()
            .unwrap()
            .to_owned();
        let short_url = format!("sqlite://{}?mode=rw", short.join("database.sqlite").display());
        sql(
            &short_url,
            &[format!("DELETE FROM {table} WHERE rowid = (SELECT MIN(rowid) FROM {table})")
                .as_str()],
        )
        .await;
        let failed = restore(short).await;
        assert!(failed.contains(&format!("rows in `{table}`")), "{failed}");
        assert!(failed.contains("was emptied again"), "{failed}");
        assert!(target_is_empty().await, "the target is empty again");
    })
    .await
    .unwrap();
}

/// Đưa file vào kho hỏng giữa chừng (file thứ hai không ghi được): file lượt này đã đưa vào bị xoá lại, database
/// về trống — không để file mồ côi trong kho (rà core K4 vòng 2).
#[tokio::test]
async fn dua_file_hong_giua_chung_khong_de_file_mo_coi() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
        seed(&source, &scratch.0.join("files-a")).await;
        let backup = scratch.0.join("backup");
        run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone(), false)
            .await
            .unwrap();
        // Kho đích: `files/b` là một file thường, nên `files/b/c` (đưa sau `files/a`) không ghi được.
        let files = scratch.0.join("files-b");
        std::fs::create_dir_all(files.join("files")).unwrap();
        std::fs::write(files.join("files/b"), "in the way").unwrap();
        let failed = run_restore(settings(test.url(), &files), backup.clone()).await.unwrap_err();
        assert!(failed.contains("was emptied again"), "{failed}");
        assert!(
            !files.join("files/a").exists(),
            "the file put before the failure is removed again"
        );
        // File đã có sẵn trong kho trước lần restore (cùng khoá): ghi đè được, nhưng lần hỏng không xoá nó.
        std::fs::write(files.join("files/a"), "kept").unwrap();
        let failed = run_restore(settings(test.url(), &files), backup).await.unwrap_err();
        assert!(failed.contains("was emptied again"), "{failed}");
        assert!(files.join("files/a").exists(), "a file that was there before is kept");
    })
    .await
    .unwrap();
}

/// Backup rồi restore mang theo cả thông tin (bảng `media_…`) lẫn nội dung (khoá
/// `media/…`) của thư viện media.
#[tokio::test]
async fn backup_mang_theo_media() {
    use autoxide_media::api::{Media, MediaVisibility};

    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let files_a = scratch.0.join("files-a");
        let storage = [("AUTOXIDE_FILES_DIR", files_a.display().to_string())];
        let runtime = crate::e2e::serve::start(test.url(), &storage).await;
        let token = crate::e2e::serve::admin_token(&runtime, "root@example.com").await;
        let auth = format!("Bearer {token}");
        let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x07\x00\x00\x00\x05\x08\x06\x00\x00\x00\x00\x00\x00\x00";
        let headers = [("authorization", auth.as_str()), ("content-type", "image/png")];
        let (_, _, uploaded) =
            crate::e2e::serve::call(&runtime, "POST", "/api/v1/media?name=a.png", &headers, png.to_vec())
                .await;
        let id: uuid::Uuid = uploaded["data"]["id"].as_str().unwrap().parse().unwrap();
        let headers = [
            ("authorization", auth.as_str()),
            ("content-type", "application/json"),
            ("if-match", "*"),
        ];
        let change = br#"{"alt": "Seven by five", "visibility": "public"}"#.to_vec();
        let (status, _, _) =
            crate::e2e::serve::call(&runtime, "PATCH", &format!("/api/v1/media/{id}"), &headers, change)
                .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        runtime.database.close().await.unwrap();

        let backup = scratch.0.join("backup");
        run_backup(settings(test.url(), &files_a), backup.clone(), false).await.unwrap();
        let restored =
            format!("sqlite://{}?mode=rwc", scratch.0.join("restored.sqlite").display());
        let files_b = scratch.0.join("files-b");
        run_restore(settings(&restored, &files_b), backup).await.unwrap();

        let runtime = runtime::start(settings(&restored, &files_b), Migrations::RequireApplied)
            .await
            .unwrap();
        let media = runtime.modules.api::<dyn Media>().unwrap();
        let item = media.find(&TenantContext::default_on(runtime.database.clone()), id).await.unwrap().unwrap();
        assert_eq!((item.width, item.height, item.alt.as_str()), (Some(7), Some(5), "Seven by five"));
        assert_eq!(item.visibility, MediaVisibility::Public);
        let storage = runtime.modules.api::<dyn Storage>().unwrap();
        let keys = storage.keys_with_prefix("media/").await.unwrap();
        assert_eq!(keys.len(), 1);
        assert!(item.url.ends_with(keys[0].rsplit('/').next().unwrap()));
        let file = storage.get(&keys[0]).await.unwrap().unwrap();
        let chunks: Vec<bytes::Bytes> = file.content.try_collect().await.unwrap();
        assert_eq!(chunks.concat(), png);
        runtime.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Bản backup chứa chỗ của bản backup theo lịch (`kernel/backups/…`): `autoxide backup` không bao giờ chép nó, restore
/// không được ghi đè bản backup của người vận hành — từ chối trước khi chạm đích (kiểm độc lập K4 vòng 2).
#[tokio::test]
async fn ban_backup_chua_cho_cua_backup_theo_lich_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
        seed(&source, &scratch.0.join("files-a")).await;
        let backup = scratch.0.join("backup");
        run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone(), false)
            .await
            .unwrap();
        let tampered = scratch.0.join("tampered");
        std::fs::create_dir_all(&tampered).unwrap();
        for file in [MANIFEST, "database.sqlite"] {
            std::fs::copy(backup.join(file), tampered.join(file)).unwrap();
        }
        copy_tree(&backup.join(FILES_DIR), &tampered.join(FILES_DIR));
        // Cùng số file: dời một file vào `kernel/backups/`.
        std::fs::create_dir_all(tampered.join("files/kernel/backups/x")).unwrap();
        std::fs::rename(tampered.join("files/files/a"), tampered.join("files/kernel/backups/x/a"))
            .unwrap();
        let refused = run_restore(settings(test.url(), &scratch.0.join("files-t")), tampered)
            .await
            .unwrap_err();
        assert!(refused.contains("never holds the scheduled backups"), "{refused}");
    })
    .await
    .unwrap();
}

/// File bị tráo giữa lúc kiểm và lúc đưa vào kho (file khác cùng tên, cùng cỡ — như thư mục bị thay bằng symlink ra
/// ngoài): không đưa vào kho, báo lỗi (kiểm độc lập K4 vòng 2).
#[tokio::test]
async fn file_bi_trao_sau_luc_kiem_khong_vao_kho() {
    let scratch = Scratch::new();
    let directory = scratch.0.join("files");
    std::fs::create_dir_all(directory.join("files")).unwrap();
    std::fs::write(directory.join("files/a"), "checked").unwrap();
    let inventory = crate::commands::backup_checks::count_files(&directory).unwrap();
    // Tráo: một file khác (tạo trước, nên inode khác) đè lên cùng tên, cùng cỡ.
    std::fs::write(directory.join("other"), "swapped").unwrap();
    std::fs::rename(directory.join("other"), directory.join("files/a")).unwrap();
    let storage = Arc::new(autoxide_testkit::MemoryStorage::new());
    let refused = load_all_or_none(storage.clone(), &directory, &inventory).await.unwrap_err();
    assert!(refused.contains("changed while the restore was running"), "{refused}");
    assert!(storage.keys().await.unwrap().is_empty());
}

/// File bị tráo thành FIFO sau lúc kiểm: mở file của bản backup trả lỗi ngay thay vì chặn chờ bên ghi.
#[cfg(unix)]
#[test]
fn open_regular_tu_choi_fifo_khong_treo() {
    let scratch = Scratch::new();
    let fifo = scratch.0.join("fifo");
    assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    let (sender, receiver) = std::sync::mpsc::channel();
    let path = fifo.clone();
    std::thread::spawn(move || {
        let _ = sender.send(super::super::backup_checks::open_regular(&path).map(|_| ()));
    });
    let result = receiver
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("open_regular must not block on a FIFO");
    assert!(result.unwrap_err().contains("not a regular file"));
    let regular = scratch.0.join("regular");
    std::fs::write(&regular, "x").unwrap();
    assert!(super::super::backup_checks::open_regular(&regular).is_ok());
}
