//! `autoxide backup` khi database có bảng chứa dữ liệu mà không module nào của chương trình sở hữu (module đã gỡ khỏi
//! binary, bảng tự tạo), trên cả SQLite và Postgres.
use super::*;

/// Mặc định từ chối và kể tên bảng (không ghi `backup.json`: thư mục không phải một bản backup); với
/// `--leave-out-unowned` thì backup phần còn lại, ghi bảng bị bỏ vào `backup.json`, in cảnh báo, và restore nhắc lại.
/// Bảng trống hay bảng lịch sử migration của module đã gỡ không làm mất dữ liệu nên không bị kể.
#[tokio::test]
async fn backup_tu_choi_bang_khong_thuoc_module_nao() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let files_a = scratch.0.join("files-a");
        seed(test.url(), &files_a).await;
        sql(
            test.url(),
            &[
                "CREATE TABLE retired_order (id INTEGER, note TEXT)",
                "INSERT INTO retired_order (id, note) VALUES (1, 'a'), (2, 'b')",
                "CREATE TABLE retired_empty (id INTEGER)",
                "CREATE TABLE retired_migrations (name TEXT)",
                "INSERT INTO retired_migrations (name) VALUES ('m0001')",
            ],
        )
        .await;

        let refused = scratch.0.join("refused");
        let error =
            run_backup(settings(test.url(), &files_a), refused.clone(), false).await.unwrap_err();
        assert!(error.contains("retired_order (2 rows)"), "{error}");
        assert!(error.contains("--leave-out-unowned"), "{error}");
        assert!(!error.contains("retired_empty"), "{error}");
        assert!(!error.contains("retired_migrations"), "{error}");
        assert!(!refused.join(MANIFEST).exists(), "a refused backup writes no manifest");

        let backup = scratch.0.join("backup");
        let report = run_backup_of(
            crate::commands::command_pools(settings(test.url(), &files_a)),
            backup.clone(),
            false,
            None,
            backup::UnownedTables::LeaveOut,
        )
        .await
        .unwrap();
        assert!(
            report.contains("WARNING") && report.contains("retired_order (2 rows)"),
            "{report}"
        );
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(backup.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(
            manifest["left_out"],
            serde_json::json!([{ "table": "retired_order", "rows": 2 }])
        );

        let restored = format!("sqlite://{}?mode=rwc", scratch.0.join("restored.sqlite").display());
        let files_b = scratch.0.join("files-b");
        let report = run_restore(settings(&restored, &files_b), backup).await.unwrap();
        assert!(report.contains("does not hold these tables: retired_order"), "{report}");
        check(&restored, &files_b).await;
    })
    .await
    .unwrap();
}
