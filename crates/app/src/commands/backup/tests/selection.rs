//! Restore một bản backup bằng chương trình bật NHIỀU module hơn bản cài đã làm bản backup, trên cả SQLite và
//! Postgres.
use super::*;

/// Bản cài chỉ bật core (`AUTOXIDE_MODULES=core`) restore bằng chương trình cùng phiên bản bật đủ module: bản sao được
/// thêm bảng của các module vắng mặt, và data upgrade của chúng (`audit/u0001_sign_chain_heads` tạo khoá chuỗi trong
/// bảng của kernel) ghi thêm dòng vào bảng có trong bản backup. Bước kiểm số dòng không được coi đó là bản backup hỏng;
/// database vừa restore đủ migration của chương trình mới và chạy được.
#[tokio::test]
async fn backup_chi_core_restore_bang_ban_du_module() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let files_a = scratch.0.join("files-a").display().to_string();
        let core = ConfigSource::from_pairs([
            ("DATABASE_URL", test.url()),
            ("AUTOXIDE_FILES_DIR", files_a.as_str()),
            ("AUTOXIDE_MODULES", "core"),
        ]);
        let settings_core = crate::settings::read(&core).unwrap();
        let migrator = settings_core.modules.migrator().unwrap();
        autoxide_testkit::prepare_from_template(&settings_core.config.database, &migrator).await;
        let database = Database::connect(&settings_core.config.database).await.unwrap();
        migrator.up(&database).await.unwrap();
        database.close().await.unwrap();
        let runtime = runtime::start(settings_core, Migrations::RequireApplied).await.unwrap();
        let accounts = runtime.modules.api::<dyn Accounts>().unwrap();
        accounts
            .create(&TenantContext::default_on(runtime.database.clone()), admin("root@example.com"))
            .await
            .unwrap();
        runtime.close().await.unwrap();

        let backup = scratch.0.join("backup");
        run_backup(crate::settings::read(&core).unwrap(), backup.clone(), false).await.unwrap();
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(backup.join(MANIFEST)).unwrap()).unwrap();
        let listed: Vec<&str> =
            manifest["migrations"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(!listed.iter().any(|name| name.starts_with("audit/")), "{listed:?}");

        // Đích: mọi module (mặc định của test crate này).
        let restored = format!("sqlite://{}?mode=rwc", scratch.0.join("restored.sqlite").display());
        let files_b = scratch.0.join("files-b");
        let report = run_restore(settings(&restored, &files_b), backup.clone()).await.unwrap();
        assert!(report.starts_with("Restored "), "{report}");
        let full = settings(&restored, &files_b);
        let target = Database::connect(&full.config.database).await.unwrap();
        assert!(full.modules.migrator().unwrap().pending(&target).await.unwrap().is_empty());
        target.close().await.unwrap();
        // Dữ liệu của bản cài core về đủ: tạo lại tài khoản thì trùng.
        let runtime = runtime::start(full, Migrations::RequireApplied).await.unwrap();
        let accounts = runtime.modules.api::<dyn Accounts>().unwrap();
        let duplicate = accounts
            .create(&TenantContext::default_on(runtime.database.clone()), admin("root@example.com"))
            .await
            .unwrap_err();
        assert_eq!(duplicate.code(), "auth.email_taken");
        runtime.close().await.unwrap();

        // Ngược lại vẫn bắt được bản backup hỏng: bớt một dòng ở bảng có trong bản backup thì từ chối.
        let damaged = scratch.0.join("damaged");
        copy_tree(&backup, &damaged);
        forget_checksums(&damaged);
        let copy = format!("sqlite://{}?mode=rw", damaged.join("database.sqlite").display());
        sql(&copy, &["DELETE FROM auth_user"]).await;
        let other = format!("sqlite://{}?mode=rwc", scratch.0.join("other.sqlite").display());
        let refused =
            run_restore(settings(&other, &scratch.0.join("files-c")), damaged).await.unwrap_err();
        assert!(refused.contains("`auth_user`"), "{refused}");
        assert!(refused.contains("incomplete or damaged"), "{refused}");
    })
    .await
    .unwrap();
}
