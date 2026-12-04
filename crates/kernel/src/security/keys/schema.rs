//! Tables of the key hierarchy (tenant level, on every database of data; they travel with the tenant when it
//! moves, and stay with the source tenant on split / merge):
//!
//! - `kernel_tenant_keys`: one row per tenant whose key exists — provider and check value, never the key.
//! - `kernel_data_keys`: data keys, each wrapped with the tenant key or the installation key. At most one
//!   active key per (tenant, purpose, kind): partial unique index on rows not yet retired.

use crate::db::{MigrationDb, Queries};
use crate::error::Error;
use crate::migration::schema;
use crate::migration::{DataStep, Index, Migration, Plan, Table};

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
