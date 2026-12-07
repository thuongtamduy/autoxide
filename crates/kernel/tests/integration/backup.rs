//! Lõi backup của kernel (bước 39, A1) trên database gate đang chọn: ghi bản backup vào nơi lưu
//! file, không chép chính các bản backup theo lịch (`kernel/backups/`).

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::host::backup::{
    BACKUP_PREFIX, BackupManifest, BackupSink, DATABASE_FILE, MANIFEST, StorageSink,
    new_private_dir, open_sqlite, write_backup,
};
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::storage::{ByteStream, Storage};
use autoxide_testkit::{MemoryStorage, TestDatabase};
use futures_util::{StreamExt as _, TryStreamExt as _};
use sea_orm::sea_query::{Alias, Query};
use uuid::Uuid;

struct CreateItems;

impl autoxide_kernel::migration::Migration for CreateItems {
    fn name(&self) -> &'static str {
        "m0001_create_items"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("shop_item")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("name", 100)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("shop_item");
    }
}

fn migrator() -> Migrator {
    Migrator::new(vec![ModuleMigrations::new("shop", vec![Box::new(CreateItems)])]).unwrap()
}

async fn connect(url: &str) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", url)]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

async fn put(storage: &MemoryStorage, key: &str, text: &str) {
    let chunks = vec![Ok(bytes::Bytes::from(text.to_owned()))];
    storage.put(key, futures_util::stream::iter(chunks).boxed()).await.unwrap();
}

async fn read(storage: &MemoryStorage, key: &str) -> Vec<u8> {
    let stored = storage.get(key).await.unwrap().unwrap();
    let chunks: Vec<bytes::Bytes> = stored.content.try_collect().await.unwrap();
    chunks.concat()
}

#[tokio::test]
async fn backup_khong_chep_thu_muc_backup() {
    TestDatabase::run(async |test| {
        let migrator = migrator();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        for name in ["chảo gang", "thớt gỗ"] {
            let insert = Query::insert()
                .into_table(Alias::new("shop_item"))
                .columns([Alias::new("id"), Alias::new("name")])
                .values_panic([Uuid::now_v7().into(), name.into()])
                .to_owned();
            sea_orm::ConnectionTrait::execute(database.write(), &insert).await.unwrap();
        }
        let storage = Arc::new(MemoryStorage::new());
        put(&storage, "media/a.jpg", "ảnh").await;
        // Một bản backup theo lịch có từ trước: không được chép vào bản mới.
        put(&storage, &format!("{BACKUP_PREFIX}main/old/{DATABASE_FILE}"), "cũ").await;

        let prefix = format!("{BACKUP_PREFIX}main/new/");
        let sink = StorageSink::new(storage.clone(), prefix.clone());
        let scratch = std::env::temp_dir().join(format!("autoxide-test-{}", Uuid::now_v7()));
        let manifest = write_backup(
            &database,
            &migrator,
            &["shop"],
            Some(storage.clone() as Arc<dyn Storage>),
            &sink,
            &scratch,
        )
        .await
        .unwrap();
        assert!(!scratch.exists(), "the scratch directory is removed");
        assert_eq!((manifest.files, manifest.file_bytes), (1, "ảnh".len() as u64));
        assert_eq!(manifest.rows(), 2);

        let mut keys = storage.keys().await.unwrap();
        keys.sort();
        let new: Vec<_> = keys.iter().filter(|key| key.starts_with(&prefix)).cloned().collect();
        assert_eq!(
            new,
            [
                format!("{prefix}{MANIFEST}"),
                format!("{prefix}{DATABASE_FILE}"),
                format!("{prefix}files/media/a.jpg"),
            ]
        );
        let written: BackupManifest =
            serde_json::from_slice(&read(&storage, &format!("{prefix}{MANIFEST}")).await).unwrap();
        assert_eq!(written, manifest);

        // File SQLite của bản backup mở được và có đủ dữ liệu.
        let file = std::env::temp_dir().join(format!("autoxide-test-{}.sqlite", Uuid::now_v7()));
        std::fs::write(&file, read(&storage, &format!("{prefix}{DATABASE_FILE}")).await).unwrap();
        let copy = open_sqlite(&file, &migrator).await.unwrap();
        let count = Query::select()
            .expr(sea_orm::sea_query::Func::count(sea_orm::sea_query::Expr::col(Alias::new("id"))))
            .from(Alias::new("shop_item"))
            .to_owned();
        let row = sea_orm::ConnectionTrait::query_one(copy.read(), &count).await.unwrap().unwrap();
        assert_eq!(row.try_get_by_index::<i64>(0).unwrap(), 2);
        copy.close().await.unwrap();
        let _ = std::fs::remove_file(&file);

        // Thư mục tạm đã có sẵn (người khác tạo trước ở thư mục tạm dùng chung): từ chối, không ghi vào, không xoá.
        let planted = std::env::temp_dir().join(format!("autoxide-test-{}", Uuid::now_v7()));
        std::fs::create_dir(&planted).unwrap();
        std::fs::write(planted.join("keep"), "x").unwrap();
        let sink = StorageSink::new(storage.clone(), format!("{BACKUP_PREFIX}main/planted/"));
        let refused = write_backup(&database, &migrator, &["shop"], None, &sink, &planted).await;
        assert!(refused.is_err(), "an existing scratch directory is refused");
        assert!(planted.join("keep").exists(), "someone else's directory is left alone");
        assert!(!planted.join(DATABASE_FILE).exists());
        std::fs::remove_dir_all(&planted).unwrap();
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Backup lấy dữ liệu từ database chính, kể cả khi có bản sao đọc (`DATABASE_READ_URL`, Postgres) trễ: bản sao ở đây
/// là một database trống — snapshot trên nó từng cho bản backup thiếu bảng.
#[tokio::test]
async fn backup_doc_database_chinh_khi_co_ban_sao_doc() {
    TestDatabase::run(async |test| {
        let migrator = migrator();
        let mut pairs = vec![("DATABASE_URL", test.url().to_owned())];
        if test.url().starts_with("postgres") {
            pairs.push(("DATABASE_READ_URL", test.extra_database().await.unwrap()));
        }
        let source =
            ConfigSource::from_pairs(pairs.iter().map(|(name, value)| (*name, value.as_str())));
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        migrator.up(&database).await.unwrap();
        for name in ["chảo", "thớt"] {
            let insert = Query::insert()
                .into_table(Alias::new("shop_item"))
                .columns([Alias::new("id"), Alias::new("name")])
                .values_panic([Uuid::now_v7().into(), name.into()])
                .to_owned();
            sea_orm::ConnectionTrait::execute(database.write(), &insert).await.unwrap();
        }
        let storage = Arc::new(MemoryStorage::new());
        let sink = StorageSink::new(storage.clone(), format!("{BACKUP_PREFIX}main/replica/"));
        let scratch = std::env::temp_dir().join(format!("autoxide-test-{}", Uuid::now_v7()));

        let manifest =
            write_backup(&database, &migrator, &["shop"], None, &sink, &scratch).await.unwrap();

        assert_eq!(manifest.rows(), 2);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Nơi nhận backup không bao giờ ghi xong (mạng treo): job hết giờ thì future bị huỷ giữa chừng.
struct Stuck;

#[async_trait::async_trait]
impl BackupSink for Stuck {
    async fn put(&self, _relative: &str, _content: ByteStream) -> Result<u64, Error> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn backup_bi_huy_giua_chung_van_don_thu_muc_tam() {
    TestDatabase::run(async |test| {
        let migrator = migrator();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        let scratch = std::env::temp_dir().join(format!("autoxide-test-{}", Uuid::now_v7()));

        let cut = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            write_backup(&database, &migrator, &["shop"], None, &Stuck, &scratch),
        )
        .await;

        assert!(cut.is_err(), "the sink never finishes");
        // Bản sao database (hash mật khẩu, secret) không được nằm lại trong thư mục tạm.
        assert!(!scratch.exists(), "the scratch directory is removed when the backup is cancelled");
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Thư mục tạm tạo mới với quyền 0700 ngay từ đầu; đường dẫn đã có (thư mục hay symlink) bị từ chối.
#[cfg(unix)]
#[test]
fn thu_muc_tam_tao_moi_va_tu_choi_co_san() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = std::env::temp_dir().join(format!("autoxide-private-{}", Uuid::now_v7()));
    std::fs::create_dir(&root).unwrap();
    let fresh = root.join("fresh");
    new_private_dir(&fresh).unwrap();
    assert_eq!(std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777, 0o700);
    assert!(new_private_dir(&fresh).is_err(), "an existing directory is refused");
    let link = root.join("link");
    std::os::unix::fs::symlink(&fresh, &link).unwrap();
    assert!(new_private_dir(&link).is_err(), "a symlink is refused");
    std::fs::remove_dir_all(&root).unwrap();
}
