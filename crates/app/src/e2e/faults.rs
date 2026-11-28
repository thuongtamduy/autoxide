//! Thử hỏng có chủ đích ở lệnh sao lưu (bước 71 G14, D-20261128-fault-tests), trên database gate đang chọn: tiến trình
//! bị giết giữa `autoxide backup` thì thư mục dở không bao giờ được nhận là bản sao lưu — `backup.json` ghi SAU CÙNG —
//! và lần sao lưu sau vẫn làm được. Phần việc nền và database có ở `crates/kernel/tests/integration/faults.rs`.

use autoxide_kernel::config::ConfigSource;
use autoxide_kernel::database::Database;
use autoxide_testkit::TestDatabase;

use crate::commands::backup::{run_backup, run_restore};

fn settings(database_url: &str, files: &std::path::Path) -> crate::settings::Settings {
    let files = files.display().to_string();
    let source = ConfigSource::from_pairs([
        ("DATABASE_URL", database_url),
        ("AUTOXIDE_FILES_DIR", files.as_str()),
    ]);
    crate::settings::read(&source).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sao_luu_bi_ngat_thi_khong_thanh_ban_sao_luu() {
    TestDatabase::run(async |test| {
        let scratch =
            std::env::temp_dir().join(format!("autoxide-faults-{}", uuid::Uuid::now_v7()));
        let files = scratch.join("files");
        // Database đã migrate đủ mọi module: có hàng trăm bảng để chép, nên lần huỷ rơi vào giữa chừng.
        let setup = settings(test.url(), &files);
        let migrator = setup.modules.migrator().unwrap();
        autoxide_testkit::prepare_from_template(&setup.config.database, &migrator).await;
        let database = Database::connect(&setup.config.database).await.unwrap();
        migrator.up(&database).await.unwrap();
        database.close().await.unwrap();

        // Giết giữa chừng ở nhiều thời điểm: thư mục có `backup.json` thì là bản đầy đủ (restore được), không có thì
        // restore từ chối nó.
        for (number, delay_ms) in [0u64, 5, 20, 50].into_iter().enumerate() {
            let directory = scratch.join(format!("cut-{number}"));
            let run =
                tokio::spawn(run_backup(settings(test.url(), &files), directory.clone(), false));
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            run.abort();
            let finished = matches!(run.await, Ok(Ok(_)));
            let complete = directory.join("backup.json").exists();
            assert!(!finished || complete, "a finished backup has its manifest");
            let target = scratch.join(format!("restored-{number}.sqlite"));
            let url = format!("sqlite://{}?mode=rwc", target.display());
            let restored =
                run_restore(settings(&url, &scratch.join(format!("f-{number}"))), directory).await;
            if complete {
                restored.unwrap();
            } else {
                let error = restored.unwrap_err();
                assert!(error.contains("is not a backup made by `autoxide backup`"), "{error}");
            }
        }

        // Lần sao lưu sau sự cố vẫn làm được và đọc lại được.
        let after = scratch.join("after");
        run_backup(settings(test.url(), &files), after.clone(), false).await.unwrap();
        let target = scratch.join("after.sqlite");
        let url = format!("sqlite://{}?mode=rwc", target.display());
        run_restore(settings(&url, &scratch.join("after-files")), after).await.unwrap();
        let _ = std::fs::remove_dir_all(&scratch);
    })
    .await
    .unwrap();
}
