//! Tables of the key hierarchy (tenant level, on every database of data; they travel with the tenant when it
//! moves, and stay with the source tenant on split / merge):
//!
//! - `kernel_tenant_keys`: one row per tenant whose key exists — provider and check value, never the key.
//! - `kernel_data_keys`: data keys, each wrapped with the tenant key or the installation key. At most one
//!   active key per (tenant, purpose, kind): partial unique index on rows not yet retired.

use crate::db::{MigrationDb, SqlQueries};
use crate::error::Error;
use crate::migration::schema;
use crate::migration::{Alter, DataStep, Index, Migration, Plan, Table};

pub(crate) const TENANT_KEYS: &str = "kernel_tenant_keys";
pub(crate) const DATA_KEYS: &str = "kernel_data_keys";
pub(crate) const ACTIVE_INDEX: &str = "kernel_data_keys_active";
/// The two key tables: never copied, never deleted per tenant except when the tenant is erased.
pub(crate) const KEY_TABLES: [&str; 2] = [TENANT_KEYS, DATA_KEYS];

pub(crate) struct CreateKeyTables;

impl Migration for CreateKeyTables {
    fn name(&self) -> &'static str {
        "k0003_key_tables"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TENANT_KEYS)
                .column(schema::uuid("tenant_id").primary_key())
                .column(schema::string_len("provider", 32))
                .column(schema::string_len("check_value", 64))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("destroyed_at")),
        );
        plan.create_table(
            Table::new(DATA_KEYS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("purpose", 120))
                .column(schema::string_len("kind", 16))
                // Tên cột có `sealed`: bản xuất dữ liệu khách bỏ cột này (`transfer::is_secret_column`).
                .column(schema::text("sealed_key"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("retired_at")),
        );
        plan.create_index(
            Index::unique(ACTIVE_INDEX)
                .on(DATA_KEYS, ["tenant_id", "purpose", "kind"])
                // Partial index: cú pháp `WHERE retired_at IS NULL` giống nhau trên SQLite và Postgres.
                .filter(r#""retired_at" IS NULL"#),
        );
        plan.create_index(
            Index::new("kernel_data_keys_lookup")
                .on(DATA_KEYS, ["tenant_id", "purpose", "kind", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        // Kiểm trước, bỏ bảng sau, cùng transaction của migration: kiểm lỗi thì không bảng nào bị bỏ.
        plan.data(RefuseKeyLoss);
        plan.drop_table(DATA_KEYS);
        plan.drop_table(TENANT_KEYS);
    }
}

/// The `retired_sequence` column of `kernel_data_keys`: for a key retired at a known position (an audit chain key),
/// the last sequence number it may have protected. A retired key stays usable to verify what it protected, but no
/// further: a leaked retired key cannot sign entries after its retirement. Expand-only (nullable column).
pub(crate) struct AddRetiredSequence;

impl Migration for AddRetiredSequence {
    fn name(&self) -> &'static str {
        "k0011_data_key_retired_sequence"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table(DATA_KEYS).add_column(schema::big_integer_null("retired_sequence")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(DATA_KEYS).drop_column("retired_sequence"));
    }
}

/// Refuses to revert while a tenant key or a data key is stored: dropping the tables would lose the data encrypted
/// with them for good.
//
// Bỏ bảng còn khoá của khách hay khoá dữ liệu (mọi loại trừ `chain` / `sign`) là mất vĩnh viễn dữ liệu mã hoá: từ
// chối. Khoá bọc bằng khoá bản cài (chuỗi audit) thì bỏ được: lùi theo thứ tự ngược, `audit` đã về `v1` trước bước
// này.
struct RefuseKeyLoss;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[async_trait::async_trait]
impl DataStep for RefuseKeyLoss {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let checks = [
            format!("SELECT COUNT(tenant_id) FROM {TENANT_KEYS}"),
            // Danh sách cho phép, không phải danh sách cấm: loại khoá thêm sau này (retention…) mặc định bị giữ.
            format!("SELECT COUNT(tenant_id) FROM {DATA_KEYS} WHERE kind NOT IN ('chain', 'sign')"),
        ];
        for count in checks {
            // tenant-scope: kiểm trước khi lùi migration, đếm khoá của mọi khách.
            // Không đọc được số đếm thì dừng, không bỏ bảng (đóng khi lỗi: `?` trả lỗi, cả migration lùi lại).
            let rows = db.sql(&count).all::<(i64,)>().await?.first().map_or(0, |(rows,)| *rows);
            if rows > 0 {
                return Err(Error::internal(format!(
                    "{rows} tenant or data key(s) are still stored: rolling back would lose the data \
                     encrypted with them for good"
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::TestDatabase;
    use sea_orm::ConnectionTrait as _;

    use super::*;
    use crate::config::{Config, ConfigReader, ConfigSource};
    use crate::database::Database;
    use crate::migration::{Migrator, ModuleMigrations};

    fn migrator() -> Migrator {
        let migrations: Vec<Box<dyn Migration>> = vec![Box::new(CreateKeyTables)];
        Migrator::new(vec![ModuleMigrations::new("kernel", migrations)]).unwrap()
    }

    async fn rows(database: &Database, table: &str) -> usize {
        let sql = format!("SELECT * FROM {table}");
        database
            .read()
            .query_all_raw(sea_orm::Statement::from_string(
                database.read().get_database_backend(),
                sql,
            ))
            .await
            .unwrap()
            .len()
    }

    // `down` từ chối khi còn khoá của khách hay khoá dữ liệu loại khác `chain` / `sign`, và khi từ chối thì không bỏ
    // bảng nào (bảng và dòng còn nguyên); chỉ còn khoá `chain` / `sign` thì lùi được. Cả SQLite và Postgres.
    #[tokio::test]
    async fn down_tu_choi_khi_con_khoa_va_khong_bo_gi() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let database = Database::connect(&config.database).await.unwrap();
            let migrator = migrator();
            migrator.up(&database).await.unwrap();
            let write = database.write();
            let tenant_key = format!(
                "INSERT INTO {TENANT_KEYS} (tenant_id, provider, check_value, created_at) \
                 VALUES ('{}', 'local', 'x', '2026-01-01T00:00:00Z')",
                uuid::Uuid::now_v7()
            );
            let data_key = |kind: &str| {
                format!(
                    "INSERT INTO {DATA_KEYS} (id, tenant_id, purpose, kind, sealed_key, created_at) \
                     VALUES ('{}', '{}', 'p', '{kind}', 's', '2026-01-01T00:00:00Z')",
                    uuid::Uuid::now_v7(),
                    uuid::Uuid::now_v7()
                )
            };

            // Còn khoá của khách: từ chối, không bỏ gì.
            write.execute_unprepared(&tenant_key).await.unwrap();
            let error = migrator.down(&database, "kernel", 1).await.unwrap_err().to_string();
            assert!(error.contains("would lose the data"), "{error}");
            assert_eq!(rows(&database, TENANT_KEYS).await, 1);
            assert_eq!(rows(&database, DATA_KEYS).await, 0);
            write.execute_unprepared(&format!("DELETE FROM {TENANT_KEYS}")).await.unwrap();

            // Khoá dữ liệu loại khác `chain` / `sign` (loại thêm sau này mặc định bị giữ): từ chối.
            write.execute_unprepared(&data_key("retention")).await.unwrap();
            let error = migrator.down(&database, "kernel", 1).await.unwrap_err().to_string();
            assert!(error.contains("would lose the data"), "{error}");
            assert_eq!(rows(&database, DATA_KEYS).await, 1);
            write.execute_unprepared(&format!("DELETE FROM {DATA_KEYS}")).await.unwrap();

            // Chỉ còn khoá bọc bằng khoá bản cài: lùi được.
            write.execute_unprepared(&data_key("chain")).await.unwrap();
            write.execute_unprepared(&data_key("sign")).await.unwrap();
            assert_eq!(migrator.down(&database, "kernel", 1).await.unwrap().len(), 1);
            assert_eq!(migrator.pending(&database).await.unwrap().len(), 1);
        })
        .await
        .unwrap();
    }
}
