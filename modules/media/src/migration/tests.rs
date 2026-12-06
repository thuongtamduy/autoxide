//! Bước dữ liệu của migration `m0005_fold_search_keys`: khoá tên của item và nhãn ghi theo schema của thời đó được
//! tính lại bằng `search::fold`; `down` trả `name_key` về `search::normalize`. Chạy trên database test đang chọn
//! (gate chạy cả SQLite và Postgres).

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::{TestDatabase, all_tenants};
use uuid::Uuid;

/// Bộ chạy migration của `media` tới ngay trước `name` (`after`: tới ngay sau).
fn migrator(name: &str, after: bool) -> Migrator {
    let mut migrations = super::all();
    let at = migrations.iter().position(|migration| migration.name() == name).unwrap();
    migrations.truncate(at + usize::from(after));
    Migrator::new(vec![ModuleMigrations::new("media", migrations)]).unwrap()
}

async fn read(database: &Database, sql: &str) -> Vec<(String, String)> {
    let transaction = all_tenants(database).begin_write().await.unwrap();
    let rows = transaction.sql(sql).all().await.unwrap();
    transaction.rollback().await.unwrap();
    rows
}

#[tokio::test]
async fn khoa_ten_cu_duoc_bo_dau_va_tra_lai_khi_lui() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let database =
            Database::connect(&reader.finish(config).unwrap().0.database).await.unwrap();
        const STEP: &str = "m0005_fold_search_keys";
        migrator(STEP, false).up(&database).await.unwrap();
        let name = "Ảnh Bìa Đẹp";
        let transaction = all_tenants(&database).begin_write().await.unwrap();
        transaction
            .sql(
                "INSERT INTO media_item (id, folder_id, name, name_key, content_type, size, sha256, alt, title, \
                 caption, visibility, version_id, created_at, updated_at) VALUES (:id, :root, :name, :key, \
                 'image/png', 1, 'abc', '', '', '', 'public', :id, :at, :at)",
            )
            .bind("id", Uuid::now_v7())
            .bind("root", Uuid::nil())
            .bind("name", name.to_owned())
            .bind("key", autoxide_kernel::unstable::search::normalize(name))
            .bind("at", Timestamp::now())
            .execute()
            .await
            .unwrap();
        transaction
            .sql(
                "INSERT INTO media_tag (id, name, name_key, created_at, updated_at) \
                 VALUES (:id, :name, :key, :at, :at)",
            )
            .bind("id", Uuid::now_v7())
            .bind("name", name.to_owned())
            .bind("key", autoxide_kernel::unstable::search::normalize(name))
            .bind("at", Timestamp::now())
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let migrator = migrator(STEP, true);
        migrator.up(&database).await.unwrap();
        let folded = autoxide_kernel::unstable::search::fold(name);
        assert_ne!(folded, autoxide_kernel::unstable::search::normalize(name));
        assert_eq!(
            read(&database, "SELECT name, name_key FROM media_item").await,
            [(name.to_owned(), folded.clone())]
        );
        assert_eq!(
            read(&database, "SELECT name, search_key FROM media_tag").await,
            [(name.to_owned(), folded)]
        );

        migrator.down(&database, "media", 1).await.unwrap();
        assert_eq!(
            read(&database, "SELECT name, name_key FROM media_item").await,
            [(name.to_owned(), autoxide_kernel::unstable::search::normalize(name))]
        );
    })
    .await
    .unwrap();
}
