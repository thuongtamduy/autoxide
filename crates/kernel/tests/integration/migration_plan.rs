//! Migration viết theo `Plan` (lớp migration của kernel): tạo / sửa / xoá bảng, index, câu SQL theo database, bước
//! dữ liệu — chạy trong transaction của migration, giống nhau trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::{ConfigReader, DatabaseBackend};
use autoxide_kernel::database::Database;
use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{
    Alter, DataStep, ForeignKey, ForeignKeyAction, Index, Migration, ModuleMigrations, Plan, Table,
    schema,
};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::all_tenants;
use uuid::Uuid;

const FIRST: &str = "0198a000-0000-7000-8000-000000000001";

struct CreateItems;

impl Migration for CreateItems {
    fn name(&self) -> &'static str {
        "m0001_create_items"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("plan_item")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("title", 50))
                .column(schema::boolean("done").default(false)),
        )
        .create_table(
            Table::new("plan_tag")
                .column(schema::uuid("item_id"))
                .column(schema::string_len("tag", 20))
                .primary_key(["item_id", "tag"])
                .foreign_key(
                    ForeignKey::new("plan_tag_item_fk")
                        .from("plan_tag", ["item_id"])
                        .to("plan_item", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        )
        .create_index(
            Index::unique("plan_item_title_unique").on("plan_item", ["tenant_id", "title"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("plan_tag").drop_table("plan_item");
    }
}

/// Bước dữ liệu: ghi một dòng, rồi sửa nó (cột vừa thêm ở cùng migration).
struct SeedItem;

#[autoxide_kernel::async_trait]
impl DataStep for SeedItem {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let id = Uuid::parse_str(FIRST).unwrap();
        db.sql(
            "INSERT INTO plan_item (id, tenant_id, title, done) VALUES (:id, :id, 'first', false)",
        )
        .bind("id", id)
        .execute()
        .await?;
        let backend = match db.backend() {
            DatabaseBackend::Sqlite => "sqlite",
            DatabaseBackend::Postgres => "postgres",
        };
        db.sql("UPDATE plan_item SET note = :note WHERE id = :id")
            .bind("note", backend.to_owned())
            .bind("id", id)
            .execute()
            .await?;
        Ok(())
    }
}

struct AddNote;

impl Migration for AddNote {
    fn name(&self) -> &'static str {
        "m0002_add_note"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("plan_item").add_column(schema::text_null("note")))
            .data(SeedItem)
            // Cùng một index, hai câu theo database: mỗi database chỉ chạy câu của nó.
            .sql_for(DatabaseBackend::Sqlite, "CREATE INDEX plan_item_note_idx ON plan_item (note)")
            .sql_for(
                DatabaseBackend::Postgres,
                "CREATE INDEX plan_item_note_idx ON plan_item USING btree (note)",
            );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("plan_item_note_idx", "plan_item")
            .sql("DELETE FROM plan_item")
            .alter_table(Alter::table("plan_item").drop_column("note"));
    }
}

/// Tạo bảng rồi đổi kiểu cột: Postgres làm được, SQLite thì không.
struct WidenTitle;

impl Migration for WidenTitle {
    fn name(&self) -> &'static str {
        "m0001_widen_title"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("widen_item")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("title", 50)),
        )
        .alter_table(Alter::table("widen_item").modify_column(schema::string_len("title", 200)));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("widen_item");
    }
}

/// Bước dữ liệu hỏng giữa chừng.
struct Fails;

#[autoxide_kernel::async_trait]
impl DataStep for Fails {
    async fn run(&self, _db: &MigrationDb<'_>) -> Result<(), Error> {
        Err(Error::internal("deliberate failure"))
    }
}

struct CreateThenFail;

impl Migration for CreateThenFail {
    fn name(&self) -> &'static str {
        "m0001_create_then_fail"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new("broken_plan").column(schema::pk_uuid("id"))).data(Fails);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("broken_plan");
    }
}

struct Irreversible;

impl Migration for Irreversible {
    fn name(&self) -> &'static str {
        "m0003_contract"
    }

    fn up(&self, _plan: &mut Plan) {}

    fn down(&self, _plan: &mut Plan) {}

    fn irreversible(&self) -> bool {
        true
    }
}

fn migrator() -> Migrator {
    Migrator::new(vec![ModuleMigrations::new(
        "plan",
        vec![Box::new(CreateItems), Box::new(AddNote)],
    )])
    .unwrap()
}

async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

async fn tables(database: &Database) -> Vec<String> {
    let read = all_tenants(database).read();
    let text = match database.backend() {
        DatabaseBackend::Sqlite => {
            "SELECT name FROM sqlite_master WHERE type IN ('table', 'index') AND name LIKE 'plan_%' ORDER BY name"
        }
        DatabaseBackend::Postgres => {
            "SELECT relname FROM pg_class WHERE relnamespace = CURRENT_SCHEMA()::regnamespace \
             AND relname LIKE 'plan_%' AND relkind IN ('r', 'i') ORDER BY relname"
        }
    };
    read.sql(text).all::<(String,)>().await.unwrap().into_iter().map(|(name,)| name).collect()
}

#[tokio::test]
async fn plan_tao_bang_index_va_chay_buoc_du_lieu_tren_ca_hai_database() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let migrator = migrator();

        migrator.up(&db).await.unwrap();

        let found = tables(&db).await;
        for name in [
            "plan_item",
            "plan_item_note_idx",
            "plan_item_title_unique",
            "plan_migrations",
            "plan_tag",
        ] {
            assert!(found.iter().any(|table| table == name), "{name} missing in {found:?}");
        }
        let rows = all_tenants(&db)
            .read()
            .sql("SELECT title, note FROM plan_item")
            .all::<(String, Option<String>)>()
            .await
            .unwrap();
        let expected = match db.backend() {
            DatabaseBackend::Sqlite => "sqlite",
            DatabaseBackend::Postgres => "postgres",
        };
        assert_eq!(rows, vec![("first".to_owned(), Some(expected.to_owned()))]);
        // Index unique của `Plan` có hiệu lực.
        let duplicate = all_tenants(&db)
            .begin_write()
            .await
            .unwrap()
            .sql("INSERT INTO plan_item (id, tenant_id, title, done) VALUES (:other, :id, 'first', false)")
            .bind("other", Uuid::now_v7())
            .bind("id", Uuid::parse_str(FIRST).unwrap())
            .execute()
            .await;
        assert!(duplicate.is_err());

        // `down` từng bước rồi về rỗng: chỉ còn bảng lịch sử (rỗng).
        migrator.down(&db, "plan", 2).await.unwrap();
        let found = tables(&db).await;
        assert!(!found.iter().any(|name| name == "plan_item"), "{found:?}");
        assert!(!found.iter().any(|name| name == "plan_tag"), "{found:?}");

        // Chạy lại được từ đầu (down đã dọn sạch).
        migrator.up(&db).await.unwrap();
        assert!(tables(&db).await.iter().any(|name| name == "plan_item_note_idx"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn buoc_du_lieu_hong_thi_ca_migration_khong_de_lai_gi() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let migrator =
            Migrator::new(vec![ModuleMigrations::new("broken", vec![Box::new(CreateThenFail)])])
                .unwrap();

        let error = migrator.up(&db).await.unwrap_err();

        assert!(error.to_string().contains("deliberate failure"), "{error}");
        let read = all_tenants(&db).read();
        let text = match db.backend() {
            DatabaseBackend::Sqlite => {
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'broken_plan'"
            }
            DatabaseBackend::Postgres => {
                "SELECT COUNT(*) FROM pg_class WHERE relname = 'broken_plan' \
                 AND relnamespace = CURRENT_SCHEMA()::regnamespace"
            }
        };
        assert_eq!(read.sql(text).all::<(i64,)>().await.unwrap(), vec![(0,)]);
    })
    .await
    .unwrap();
}

#[test]
fn migration_theo_plan_giu_ten_va_irreversible_qua_bo_chay() {
    let migration: Box<dyn Migration> = Box::new(Irreversible);
    assert_eq!(migration.name(), "m0003_contract");
    assert!(migration.irreversible());
    let reversible: Box<dyn Migration> = Box::new(CreateItems);
    assert!(!reversible.irreversible());
}

#[tokio::test]
async fn doi_kieu_cot_la_loi_ro_tren_sqlite_va_chay_duoc_tren_postgres() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let migrator =
            Migrator::new(vec![ModuleMigrations::new("widen", vec![Box::new(WidenTitle)])])
                .unwrap();

        let result = migrator.up(&db).await;

        let read = all_tenants(&db).read();
        match db.backend() {
            DatabaseBackend::Sqlite => {
                // Lỗi trả về (không panic), nói rõ thao tác nào; kế hoạch bị chặn trước bước đầu nên
                // bảng cũng chưa được tạo.
                let message = result.unwrap_err().to_string();
                assert!(message.contains("SQLite cannot change"), "{message}");
                assert!(
                    message.contains("`title`") && message.contains("`widen_item`"),
                    "{message}"
                );
                let count = read
                    .sql("SELECT COUNT(*) FROM sqlite_master WHERE name = 'widen_item'")
                    .all::<(i64,)>()
                    .await
                    .unwrap();
                assert_eq!(count, vec![(0,)]);
            }
            DatabaseBackend::Postgres => {
                result.unwrap();
                let width = read
                    .sql(
                        "SELECT character_maximum_length::bigint FROM information_schema.columns \
                         WHERE table_schema = CURRENT_SCHEMA() AND table_name = 'widen_item' \
                         AND column_name = 'title'",
                    )
                    .all::<(i64,)>()
                    .await
                    .unwrap();
                assert_eq!(width, vec![(200,)]);
            }
        }
    })
    .await
    .unwrap();
}

/// Bước migration chạy lâu hơn trần thời gian câu của Postgres.
struct SlowStep;

impl Migration for SlowStep {
    fn name(&self) -> &'static str {
        "m0001_slow_step"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new("slow_item").column(schema::pk_uuid("id")))
            .sql_for(DatabaseBackend::Postgres, "SELECT pg_sleep(2)");
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("slow_item");
    }
}

// Migration schema (vd thêm index trên bảng lớn) không theo `AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS`: trần 1 giây,
// bước 2 giây vẫn xong (SQLite không có trần, bước chỉ tạo bảng).
#[tokio::test]
async fn migration_khong_theo_tran_thoi_gian_cau() {
    TestDatabase::run(async |database| {
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database.url()),
            ("AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS", "1"),
        ]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let db = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let migrator =
            Migrator::new(vec![ModuleMigrations::new("slow", vec![Box::new(SlowStep)])]).unwrap();
        migrator.up(&db).await.unwrap();
        db.close().await.unwrap();
    })
    .await
    .unwrap();
}
