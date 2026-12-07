//! Migration chạy trên database chính, đúng cả khi có bản sao đọc trễ và khi tiến trình khác đang ghi: lịch sử
//! migration đọc trên database chính (không trên pool đọc), transaction migration trên SQLite giữ quyền ghi từ đầu
//! (`BEGIN IMMEDIATE`).

use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, DatabaseBackend};
use autoxide_kernel::database::Database;
use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::{TestDatabase, all_tenants};

struct CreateTable {
    name: &'static str,
    table: &'static str,
}

impl Migration for CreateTable {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new(self.table).column(schema::pk_uuid("id")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(self.table);
    }
}

async fn connect(pairs: Vec<(&str, String)>) -> Database {
    let source =
        ConfigSource::from_pairs(pairs.iter().map(|(name, value)| (*name, value.as_str())));
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

#[tokio::test]
async fn lich_su_migration_doc_tren_database_chinh_khi_co_ban_sao_doc() {
    TestDatabase::run(async |test| {
        let mut pairs = vec![("DATABASE_URL", test.url().to_owned())];
        if test.backend() == DatabaseBackend::Postgres {
            // Bản sao đọc "trễ mãi": một database trống, chưa thấy migration nào.
            pairs.push(("DATABASE_READ_URL", test.extra_database().await.unwrap()));
        }
        let db = connect(pairs).await;
        let migrator = Migrator::new(vec![ModuleMigrations::new(
            "notes",
            vec![
                Box::new(CreateTable { name: "m0001_create_note", table: "notes_note" }),
                Box::new(CreateTable { name: "m0002_create_draft", table: "notes_draft" }),
            ],
        )])
        .unwrap();

        assert_eq!(migrator.up(&db).await.unwrap().len(), 2);
        assert!(migrator.pending(&db).await.unwrap().is_empty(), "applied migrations seen");
        // Chạy lại không áp lại (bản sao trễ từng làm `up` chạy lại `CREATE TABLE` và hỏng).
        assert!(migrator.up(&db).await.unwrap().is_empty());
        let reverted = migrator.down(&db, "notes", 1).await.unwrap();
        assert_eq!(reverted.len(), 1);
        assert_eq!(reverted[0].name, "m0002_create_draft");
    })
    .await
    .unwrap();
}

/// Bước dữ liệu đọc trước rồi ghi; ở giữa, một tiến trình khác (database mở riêng trên cùng file) thử ghi.
struct ReadThenWrite {
    other: Database,
}

#[async_trait::async_trait]
impl DataStep for ReadThenWrite {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let _: Vec<(i64,)> = db.sql("SELECT COUNT(*) FROM notes_seen").all().await?;
        // Tiến trình khác ghi: với `BEGIN` (DEFERRED) nó ghi xong ngay và bước dưới hỏng (SQLITE_BUSY_SNAPSHOT); với
        // `BEGIN IMMEDIATE` nó phải chờ migration xong — không chờ nó ở đây.
        let other = self.other.clone();
        let _ = tokio::time::timeout(Duration::from_millis(300), async move {
            let tx = all_tenants(&other).begin_write().await?;
            tx.sql("INSERT INTO notes_other (id) VALUES (1)").execute().await?;
            tx.commit().await
        })
        .await;
        db.sql("INSERT INTO notes_seen (id) VALUES (1)").execute().await?;
        Ok(())
    }
}

struct Seen {
    other: Database,
}

impl Migration for Seen {
    fn name(&self) -> &'static str {
        "m0002_seen"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(ReadThenWrite { other: self.other.clone() });
    }

    fn down(&self, _plan: &mut Plan) {}
}

#[tokio::test]
async fn migration_doc_roi_ghi_khong_hong_khi_tien_trinh_khac_ghi_giua_chung() {
    TestDatabase::run(async |test| {
        let db = connect(vec![("DATABASE_URL", test.url().to_owned())]).await;
        let tx = all_tenants(&db).begin_write().await.unwrap();
        for ddl in [
            "CREATE TABLE notes_seen (id bigint PRIMARY KEY)",
            "CREATE TABLE notes_other (id bigint PRIMARY KEY)",
        ] {
            tx.sql(ddl).execute().await.unwrap();
        }
        tx.commit().await.unwrap();
        let other = connect(vec![("DATABASE_URL", test.url().to_owned())]).await;
        let migrator = Migrator::new(vec![ModuleMigrations::new(
            "notes",
            vec![
                Box::new(CreateTable { name: "m0001_create_note", table: "notes_note" }),
                Box::new(Seen { other: other.clone() }),
            ],
        )])
        .unwrap();

        migrator.up(&db).await.unwrap();

        let seen: Vec<(i64,)> =
            all_tenants(&db).read().sql("SELECT id FROM notes_seen").all().await.unwrap();
        assert_eq!(seen, vec![(1,)]);
    })
    .await
    .unwrap();
}
