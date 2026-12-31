//! `upgrade` và file SQLite trên máy: file chưa có, file đang bị tiến trình khác giữ khoá ghi. Chỉ SQLite: database Postgres không
//! phải file của máy này.

use super::*;

/// Xem trước trên máy chưa có database: kế hoạch cài mới đúng như trên một database trống, và không tạo gì trên đĩa.
#[tokio::test]
async fn xem_truoc_khi_chua_co_file_thi_khong_tao_gi() {
    let dir = scratch("no-file");
    let url = format!("sqlite://{}", dir.join("data/app.sqlite").display());
    let dry_run = Arguments { dry_run: true, ..Arguments::default() };
    let plan = async || {
        execute(&dry_run, settings(&url, &dir), || Ok(settings(&url, &dir))).await.unwrap()
    };
    let planned = plan().await;
    assert_eq!(planned.outcome, Outcome::Planned, "{planned:?}");
    let message = planned.message.clone().unwrap_or_default();
    assert!(message.contains("no database file `app.sqlite`"), "{message}");
    assert!(!message.contains("://"), "{message}");
    assert!(!dir.exists(), "dry run không tạo thư mục, file hay khoá");

    // Cùng kế hoạch với database trống có thật.
    let setup = settings(&url, &dir);
    Database::connect(&setup.config.database).await.unwrap().close().await.unwrap();
    let empty = plan().await;
    assert_eq!((empty.outcome, empty.pending), (Outcome::Planned, planned.pending), "{empty:?}");
    assert!(planned.pending > 0);
    let _ = std::fs::remove_dir_all(dir);
}

/// Bên khác đang giữ khoá ghi: `--dry-run` chỉ đọc nên vẫn chạy; lệnh thật cần ghi thì bị từ chối sau thời gian chờ,
/// lời báo nói đúng nguyên nhân (khoá) kèm cách xử lý, và chưa áp dụng gì.
#[tokio::test]
async fn file_dang_bi_giu_khoa_ghi_thi_noi_ro() {
    let dir = scratch("locked");
    let url = format!("sqlite://{}", dir.join("app.sqlite").display());
    // Chỉ lần chạy bị chặn chờ 1 giây. Mọi lần khác mở với thời gian chờ mặc định: thời gian đó cũng là hạn của cả việc mở file,
    // mà lần mở đầu tạo file và chuyển sang WAL phải đợi đĩa ghi xong (`fsync`) — đĩa máy CI bận thì quá 1 giây dù không ai
    // giữ khoá.
    let read = || {
        let files = dir.join("files").display().to_string();
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", url.as_str()),
            ("AUTOXIDE_FILES_DIR", files.as_str()),
            ("AUTOXIDE_DATABASE_WAIT_SECONDS", "1"),
        ]);
        crate::settings::read(&source).unwrap()
    };
    let other = Database::connect(&settings(&url, &dir).config.database).await.unwrap();
    // Bảng có index mà chưa có thống kê: lúc mở, SQLite muốn phân tích nó (`PRAGMA optimize`, cần khoá ghi). Việc phụ đó
    // gặp khoá thì bỏ qua, không làm hỏng lệnh.
    for sql in [
        "CREATE TABLE waits (id INTEGER, name TEXT)",
        "CREATE INDEX waits_name ON waits (name)",
        "INSERT INTO waits VALUES (1, 'a'), (2, 'b')",
    ] {
        sea_orm::ConnectionTrait::execute_unprepared(other.write(), sql).await.unwrap();
    }
    let writing = other.begin_write().await.unwrap();
    let dry_run = Arguments { dry_run: true, ..Arguments::default() };
    let planned =
        execute(&dry_run, settings(&url, &dir), || Ok(settings(&url, &dir))).await.unwrap();
    assert_eq!(planned.outcome, Outcome::Planned, "{planned:?}");
    assert!(planned.pending > 0, "{planned:?}");

    let real = Arguments::default();
    let blocked = execute(&real, read(), || Ok(read())).await.unwrap();
    assert_eq!((blocked.outcome, blocked.applied), (Outcome::Refused, 0), "{blocked:?}");
    let message = blocked.message.unwrap_or_default();
    assert!(message.contains("another process is holding the write lock"), "{message}");
    assert!(message.contains("wait for that process or stop it, then run again"), "{message}");
    assert!(message.contains("AUTOXIDE_DATABASE_WAIT_SECONDS"), "{message}");
    assert!(message.contains("database is locked"), "{message}");
    assert!(!message.contains("cannot connect"), "{message}");
    // Bên kia xong thì chạy lại được.
    writing.rollback().await.unwrap();
    let done = execute(&real, settings(&url, &dir), || Ok(settings(&url, &dir))).await.unwrap();
    assert_eq!(done.outcome, Outcome::Done, "{done:?}");
    other.close().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
