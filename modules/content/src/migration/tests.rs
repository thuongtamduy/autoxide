//! Bước dữ liệu của migration `m0014_redirect_search`: chuyển hướng ghi theo schema của thời đó nhận `search_key`
//! tính bằng hàm của service. Chạy trên database test đang chọn (gate chạy cả SQLite và Postgres).

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::{TestDatabase, all_tenants};
use uuid::Uuid;

/// Chạy migration của `content` tới ngay trước `name` (`after`: tới ngay sau).
async fn up_to(database: &Database, name: &str, after: bool) {
    let mut migrations = super::all();
    let at = migrations.iter().position(|migration| migration.name() == name).unwrap();
    migrations.truncate(at + usize::from(after));
    Migrator::new(vec![ModuleMigrations::new("content", migrations)])
        .unwrap()
        .up(database)
        .await
        .unwrap();
}

#[tokio::test]
async fn chuyen_huong_cu_nhan_khoa_tim() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let database =
            Database::connect(&reader.finish(config).unwrap().0.database).await.unwrap();
        up_to(&database, "m0014_redirect_search", false).await;
        let redirects = [("/Tin-Tức/Bài-Cũ", Some("https://example.com/Mới")), ("/gioi-thieu", None)];
        let transaction = all_tenants(&database).begin_write().await.unwrap();
        for (from, to) in redirects {
            transaction
                .sql(
                    "INSERT INTO content_redirects (id, tenant_id, locale, from_path, to_url, status_code, source, \
                     created_at, updated_at) VALUES (:id, :owner, 'vi', :from, :to, 301, 'manual', :at, :at)",
                )
                .bind("id", Uuid::now_v7())
                .bind("owner", Uuid::from_u128(0xA1))
                .bind("from", from.to_owned())
                .bind("to", to.map(str::to_owned))
                .bind("at", Timestamp::now())
                .execute()
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();

        up_to(&database, "m0014_redirect_search", true).await;
        let transaction = all_tenants(&database).begin_write().await.unwrap();
        let rows: Vec<(String, Option<String>, String)> = transaction
            .sql("SELECT from_path, to_url, search_key FROM content_redirects")
            .all()
            .await
            .unwrap();
        transaction.rollback().await.unwrap();
        assert_eq!(rows.len(), 2);
        for (from, to, key) in rows {
            assert!(!key.is_empty());
            assert_eq!(key, crate::publishing::redirects::search_key(&from, to.as_deref()));
        }
    })
    .await
    .unwrap();
}
