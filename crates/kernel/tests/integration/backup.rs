//! Lõi backup của kernel trên database gate đang chọn: ghi bản backup vào nơi lưu
//! file, không chép chính các bản backup theo lịch (`kernel/backups/`).

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::host::backup::{
    BACKUP_PREFIX, BackupManifest, BackupOptions, BackupSink, DATABASE_FILE, MANIFEST, StorageSink,
    UnownedTables, new_private_dir, open_sqlite, open_sqlite_where, table_rows, write_backup,
    write_backup_with,
};
use autoxide_kernel::host::transfer::Pace;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::storage::Storage;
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

struct CreateEmpty;

impl autoxide_kernel::migration::Migration for CreateEmpty {
    fn name(&self) -> &'static str {
        "m0002_create_empty"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new("shop_empty").column(schema::pk_uuid("id")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("shop_empty");
    }
}

fn migrator() -> Migrator {
    Migrator::new(vec![ModuleMigrations::new(
        "shop",
        vec![Box::new(CreateItems), Box::new(CreateEmpty)],
    )])
    .unwrap()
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
        // `%41` là chữ thô trong tên file, không phải mã `%XX` của URL.
        let file = std::env::temp_dir().join(format!("autoxide-test-%41{}.sqlite", Uuid::now_v7()));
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

/// Bảng có dữ liệu mà không module nào của bản backup sở hữu: mặc định dừng, kể tên bảng; `UnownedTables::LeaveOut`
/// (job theo lịch) thì backup phần còn lại và ghi bảng bị bỏ vào `backup.json`. Bảng trống không bị kể.
#[tokio::test]
async fn backup_bao_bang_khong_thuoc_module_nao() {
    TestDatabase::run(async |test| {
        let migrator = migrator();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        let backend = sea_orm::ConnectionTrait::get_database_backend(database.write());
        for sql in [
            "CREATE TABLE gone_order (id INTEGER)",
            "INSERT INTO gone_order (id) VALUES (1), (2), (3)",
            "CREATE TABLE gone_empty (id INTEGER)",
        ] {
            let statement = autoxide_kernel::database::statement(backend, sql, []);
            sea_orm::ConnectionTrait::execute_raw(database.write(), statement).await.unwrap();
        }
        let storage = Arc::new(MemoryStorage::new());
        let sink = StorageSink::new(storage.clone(), format!("{BACKUP_PREFIX}main/unowned/"));

        let scratch = std::env::temp_dir().join(format!("autoxide-test-{}", Uuid::now_v7()));
        let refused = write_backup(&database, &migrator, &["shop"], None, &sink, &scratch)
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("gone_order (3 rows)"), "{refused}");
        assert!(!refused.contains("gone_empty"), "{refused}");
        assert!(storage.keys().await.unwrap().is_empty(), "a refused backup writes nothing");

        let scratch = std::env::temp_dir().join(format!("autoxide-test-{}", Uuid::now_v7()));
        let of = BackupOptions::default().with_unowned(UnownedTables::LeaveOut);
        let manifest =
            write_backup_with(&database, &migrator, &["shop"], None, &sink, &scratch, of)
                .await
                .unwrap();
        assert_eq!(manifest.left_out.len(), 1);
        assert_eq!(
            (manifest.left_out[0].table.as_str(), manifest.left_out[0].rows),
            ("gone_order", 3)
        );
        assert!(manifest.tables.iter().all(|table| table.table != "gone_order"));
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Mọi bảng `backup.json` kể (cả bảng 0 dòng) có mặt trong `database.sqlite` của bản backup, đúng số dòng — đọc file
/// nguyên trạng, không chạy migration nào lên nó (migration sẽ tạo lại bảng thiếu và che lỗi).
#[tokio::test]
async fn backup_co_ca_bang_rong() {
    TestDatabase::run(async |test| {
        let migrator = migrator();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        let insert = Query::insert()
            .into_table(Alias::new("shop_item"))
            .columns([Alias::new("id"), Alias::new("name")])
            .values_panic([Uuid::now_v7().into(), "ấm".into()])
            .to_owned();
        sea_orm::ConnectionTrait::execute(database.write(), &insert).await.unwrap();
        let storage = Arc::new(MemoryStorage::new());
        let prefix = format!("{BACKUP_PREFIX}main/empty/");
        let sink = StorageSink::new(storage.clone(), prefix.clone());
        let scratch = std::env::temp_dir().join(format!("autoxide-test-{}", Uuid::now_v7()));
        let manifest =
            write_backup(&database, &migrator, &["shop"], None, &sink, &scratch).await.unwrap();
        let listed: Vec<(&str, u64)> =
            manifest.tables.iter().map(|table| (table.table.as_str(), table.rows)).collect();
        assert!(listed.contains(&("shop_empty", 0)), "{listed:?}");
        assert!(listed.contains(&("shop_item", 1)), "{listed:?}");

        let file = std::env::temp_dir().join(format!("autoxide-test-{}.sqlite", Uuid::now_v7()));
        std::fs::write(&file, read(&storage, &format!("{prefix}{DATABASE_FILE}")).await).unwrap();
        let copy = open_sqlite_where(&file, &migrator, &|_, _| false).await.unwrap();
        let names: Vec<&str> = listed.iter().map(|(table, _)| *table).collect();
        let found = table_rows(&copy, &names).await.unwrap();
        for ((table, rows), (_, held)) in listed.iter().zip(&found) {
            assert_eq!(*held, Some(*rows), "`{table}` trong database.sqlite: {found:?}");
        }
        copy.close().await.unwrap();
        let _ = std::fs::remove_file(&file);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

// Mọi dòng của `shop_item` trong file `database.sqlite` của một bản backup ở nơi lưu, theo id.
async fn items_of(
    storage: &MemoryStorage,
    prefix: &str,
    migrator: &Migrator,
) -> Vec<(Uuid, String)> {
    let file = std::env::temp_dir().join(format!("autoxide-test-{}.sqlite", Uuid::now_v7()));
    std::fs::write(&file, read(storage, &format!("{prefix}{DATABASE_FILE}")).await).unwrap();
    let copy = open_sqlite_where(&file, migrator, &|_, _| false).await.unwrap();
    let select = Query::select()
        .columns([Alias::new("id"), Alias::new("name")])
        .from(Alias::new("shop_item"))
        .order_by(Alias::new("id"), sea_orm::Order::Asc)
        .to_owned();
    let rows = sea_orm::ConnectionTrait::query_all(copy.write(), &select).await.unwrap();
    let items =
        rows.iter().map(|row| (row.try_get("", "id").unwrap(), row.try_get("", "name").unwrap()));
    let items = items.collect();
    copy.close().await.unwrap();
    let _ = std::fs::remove_file(&file);
    items
}

/// Backup theo lịch chép có nghỉ giữa các lô (`AUTOXIDE_BACKUP_SPEED_PERCENT`): bản backup giống hệt bản chép liền —
/// cùng `backup.json` (bảng, số dòng) và cùng từng dòng khi mở `database.sqlite` ra đọc. Nhiều lô (hơn 100 dòng mỗi lô)
/// để đường nghỉ thật sự chạy.
#[tokio::test]
async fn backup_cham_cho_ban_giong_het_ban_chep_lien() {
    TestDatabase::run(async |test| {
        let migrator = migrator();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        for chunk in 0..25 {
            let mut insert = Query::insert();
            insert
                .into_table(Alias::new("shop_item"))
                .columns([Alias::new("id"), Alias::new("name")]);
            for index in 0..100 {
                insert.values_panic([Uuid::now_v7().into(), format!("món {chunk}-{index}").into()]);
            }
            sea_orm::ConnectionTrait::execute(database.write(), &insert).await.unwrap();
        }
        let storage = Arc::new(MemoryStorage::new());
        let mut manifests = Vec::new();
        let mut items = Vec::new();
        for (name, pace) in [("full", Pace::FULL), ("paced", Pace::percent(50))] {
            let prefix = format!("{BACKUP_PREFIX}main/{name}/");
            let sink = StorageSink::new(storage.clone(), prefix.clone());
            let scratch = std::env::temp_dir().join(format!("autoxide-test-{}", Uuid::now_v7()));
            let of = BackupOptions::default().with_pace(pace);
            let manifest =
                write_backup_with(&database, &migrator, &["shop"], None, &sink, &scratch, of)
                    .await
                    .unwrap();
            manifests.push((manifest.tables, manifest.migrations, manifest.source));
            items.push(items_of(&storage, &prefix, &migrator).await);
        }
        assert_eq!(manifests[0], manifests[1]);
        assert_eq!(items[0].len(), 2500);
        assert_eq!(items[0], items[1]);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Chép có nghỉ vẫn đọc trong một snapshot: trong lúc backup chép chậm, một luồng khác liên tục ghi một cặp dòng vào hai
/// bảng trong cùng transaction. Bản backup phải có số dòng hai bảng bằng nhau (cùng một thời điểm), dù bảng sau được chép
/// muộn hơn bảng trước trong khi các cặp mới vẫn đổ vào.
#[tokio::test]
async fn backup_cham_van_nhat_quan_khi_dang_ghi() {
    TestDatabase::run(async |test| {
        let migrator = migrator();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        async fn pair(database: &Database, name: String) {
            let transaction = database.begin_write().await.unwrap();
            let id = Uuid::now_v7();
            let item = Query::insert()
                .into_table(Alias::new("shop_item"))
                .columns([Alias::new("id"), Alias::new("name")])
                .values_panic([id.into(), name.into()])
                .to_owned();
            let empty = Query::insert()
                .into_table(Alias::new("shop_empty"))
                .columns([Alias::new("id")])
                .values_panic([id.into()])
                .to_owned();
            sea_orm::ConnectionTrait::execute(&transaction, &item).await.unwrap();
            sea_orm::ConnectionTrait::execute(&transaction, &empty).await.unwrap();
            transaction.commit().await.unwrap();
        }
        for index in 0..2000 {
            pair(&database, format!("món {index}")).await;
        }
        let storage = Arc::new(MemoryStorage::new());
        let prefix = format!("{BACKUP_PREFIX}main/paced/");
        let sink = StorageSink::new(storage.clone(), prefix.clone());
        let scratch = std::env::temp_dir().join(format!("autoxide-test-{}", Uuid::now_v7()));
        let of = BackupOptions::default().with_pace(Pace::percent(10));
        let done = std::sync::atomic::AtomicBool::new(false);
        let backup = async {
            let manifest =
                write_backup_with(&database, &migrator, &["shop"], None, &sink, &scratch, of).await;
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            manifest.unwrap()
        };
        let writer = async {
            let mut written = 0u64;
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                pair(&database, format!("mới {written}")).await;
                written += 1;
                tokio::task::yield_now().await;
            }
            written
        };
        let (manifest, written) = tokio::join!(backup, writer);
        let rows =
            |name: &str| manifest.tables.iter().find(|table| table.table == name).unwrap().rows;
        assert_eq!(
            rows("shop_item"),
            rows("shop_empty"),
            "{:?}, {written} pairs written",
            manifest.tables
        );
        assert!(rows("shop_item") >= 2000);
        // Có dòng được ghi SAU khi snapshot mở (nguồn giờ nhiều hơn bản backup): test thật sự thử ghi đồng thời.
        let select = Query::select()
            .expr_as(sea_orm::sea_query::Expr::cust("COUNT(*)"), Alias::new("rows"))
            .from(Alias::new("shop_item"))
            .to_owned();
        let row = sea_orm::ConnectionTrait::query_one(database.write(), &select).await.unwrap();
        let source: i64 = row.unwrap().try_get("", "rows").unwrap();
        assert!(written > 0);
        assert!(
            source as u64 > rows("shop_item"),
            "{source} rows now, backup has {:?}",
            manifest.tables
        );
        assert_eq!(items_of(&storage, &prefix, &migrator).await.len() as u64, rows("shop_item"));
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}
