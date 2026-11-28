//! Thử hỏng có chủ đích ở lệnh sao lưu (bước 71 G14, D-20261128-fault-tests), trên database gate đang chọn: tiến trình
//! bị giết giữa `autoxide backup` thì thư mục dở không bao giờ được nhận là bản sao lưu, và lần sao lưu sau vẫn làm được.
//! Kiểm theo mốc tất định, không theo đồng hồ: `backup.json` là file ghi SAU CÙNG (mọi file khác đã xong khi nó có mặt),
//! nên mọi điểm cắt trước nó để lại đúng trạng thái "có dữ liệu, không có `backup.json`" — bài dựng lại trạng thái đó
//! và cả điểm cắt trước khi lệnh kịp chạy. Chỉ module lõi (`AUTOXIDE_MODULES=core`) để bài nhanh. Phần việc nền và
//! database có ở `crates/kernel/tests/integration/faults.rs`.

use std::path::{Path, PathBuf};

use autoxide_kernel::config::ConfigSource;
use autoxide_kernel::database::Database;
use autoxide_testkit::TestDatabase;

use crate::commands::backup::{run_backup, run_restore};

fn settings(database_url: &str, files: &Path) -> crate::settings::Settings {
    let files = files.display().to_string();
    let source = ConfigSource::from_pairs([
        ("DATABASE_URL", database_url),
        ("AUTOXIDE_FILES_DIR", files.as_str()),
        ("AUTOXIDE_MODULES", "core"),
    ]);
    crate::settings::read(&source).unwrap()
}

/// Mọi file (không phải thư mục) dưới `root`.
fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { pending.push(path) } else { found.push(path) }
        }
    }
    found
}

/// Chép `from` sang `to`, bỏ `backup.json`: thư mục mà tiến trình bị giết ngay trước khi ghi nó để lại.
fn copy_without_manifest(from: &Path, to: &Path) {
    for file in files_under(from) {
        if file.file_name().is_some_and(|name| name == "backup.json") {
            continue;
        }
        let target = to.join(file.strip_prefix(from).unwrap());
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(&file, &target).unwrap();
    }
}

async fn restore_into_new_sqlite(
    scratch: &Path,
    name: &str,
    directory: PathBuf,
) -> Result<String, String> {
    let url = format!("sqlite://{}?mode=rwc", scratch.join(format!("{name}.sqlite")).display());
    run_restore(settings(&url, &scratch.join(format!("{name}-files"))), directory).await
}

#[tokio::test]
async fn sao_luu_bi_ngat_thi_khong_thanh_ban_sao_luu() {
    TestDatabase::run(async |test| {
        let scratch =
            std::env::temp_dir().join(format!("autoxide-faults-{}", uuid::Uuid::now_v7()));
        let files = scratch.join("files");
        let setup = settings(test.url(), &files);
        let migrator = setup.modules.migrator().unwrap();
        let database = Database::connect(&setup.config.database).await.unwrap();
        migrator.up(&database).await.unwrap();
        database.close().await.unwrap();

        // Bản đầy đủ: `backup.json` ghi sau cùng — không file nào mới hơn nó.
        let full = scratch.join("full");
        run_backup(settings(test.url(), &files), full.clone(), false).await.unwrap();
        let manifest = std::fs::metadata(full.join("backup.json")).unwrap().modified().unwrap();
        for file in files_under(&full) {
            let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
            assert!(modified <= manifest, "{} was written after backup.json", file.display());
        }

        // Cắt ngay trước `backup.json`: có dữ liệu, không có bản kê — restore từ chối.
        let cut = scratch.join("cut-before-manifest");
        copy_without_manifest(&full, &cut);
        assert!(cut.join("database.sqlite").exists());
        let error = restore_into_new_sqlite(&scratch, "cut", cut).await.unwrap_err();
        assert!(error.contains("is not a backup made by `autoxide backup`"), "{error}");

        // Cắt trước khi lệnh kịp chạy (task bị huỷ trước lần chạy đầu tiên): không có bản sao lưu nào.
        let early = scratch.join("cut-at-start");
        let run = tokio::spawn(run_backup(settings(test.url(), &files), early.clone(), false));
        run.abort();
        assert!(run.await.unwrap_err().is_cancelled());
        let error = restore_into_new_sqlite(&scratch, "early", early).await.unwrap_err();
        assert!(error.contains("is not a backup made by `autoxide backup`"), "{error}");

        // Bản đầy đủ restore được, và lần sao lưu sau sự cố vẫn làm được và đọc lại được.
        restore_into_new_sqlite(&scratch, "full", full).await.unwrap();
        let after = scratch.join("after");
        run_backup(settings(test.url(), &files), after.clone(), false).await.unwrap();
        restore_into_new_sqlite(&scratch, "after", after).await.unwrap();
        let _ = std::fs::remove_dir_all(&scratch);
    })
    .await
    .unwrap();
}
