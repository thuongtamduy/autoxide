//! Tables of the key hierarchy (tenant level, on every database of data; they travel with the tenant when it
//! moves, and stay with the source tenant on split / merge):
//!
//! - `kernel_tenant_keys`: one row per tenant whose key exists — provider and check value, never the key.
//! - `kernel_data_keys`: data keys, each wrapped with the tenant key or the installation key. At most one
//!   active key per (tenant, purpose, kind): partial unique index on rows not yet retired.

use crate::migration::prelude::*;
use crate::migration::schema;
use sea_orm::sea_query::{Expr, ExprTrait as _};

pub(crate) const TENANT_KEYS: &str = "kernel_tenant_keys";
pub(crate) const DATA_KEYS: &str = "kernel_data_keys";
pub(crate) const ACTIVE_INDEX: &str = "kernel_data_keys_active";
/// The two key tables: never copied, never deleted per tenant except when the tenant is erased.
pub(crate) const KEY_TABLES: [&str; 2] = [TENANT_KEYS, DATA_KEYS];

pub(crate) struct CreateKeyTables;

impl MigrationName for CreateKeyTables {
    fn name(&self) -> &str {
        "k0003_key_tables"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateKeyTables {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Alias::new(TENANT_KEYS))
                    .col(schema::uuid("tenant_id").primary_key())
                    .col(schema::string_len("provider", 32))
                    .col(schema::string_len("check_value", 64))
                    .col(schema::timestamp_with_time_zone("created_at"))
                    .col(schema::timestamp_with_time_zone_null("destroyed_at"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table(Alias::new(DATA_KEYS))
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::string_len("purpose", 120))
                    .col(schema::string_len("kind", 16))
                    // Tên cột có `sealed`: bản xuất dữ liệu khách bỏ cột này (`transfer::is_secret_column`).
                    .col(schema::text("sealed_key"))
                    .col(schema::timestamp_with_time_zone("created_at"))
                    .col(schema::timestamp_with_time_zone_null("retired_at"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name(ACTIVE_INDEX)
                    .table(Alias::new(DATA_KEYS))
                    .col(Alias::new("tenant_id"))
                    .col(Alias::new("purpose"))
                    .col(Alias::new("kind"))
                    .unique()
                    // Partial index: cú pháp `WHERE retired_at IS NULL` giống nhau trên SQLite và Postgres.
                    .and_where(Expr::col(Alias::new("retired_at")).is_null())
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("kernel_data_keys_lookup")
                    .table(Alias::new(DATA_KEYS))
                    .col(Alias::new("tenant_id"))
                    .col(Alias::new("purpose"))
                    .col(Alias::new("kind"))
                    .col(Alias::new("id"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // Bỏ bảng còn khoá của khách hay khoá dữ liệu (mọi loại trừ `chain` / `sign`) là mất vĩnh viễn dữ liệu mã hoá: từ chối. Khoá bọc
        // bằng khoá bản cài (chuỗi audit) thì bỏ được: lùi theo thứ tự ngược, `audit` đã về `v1` trước bước này.
        let checks = [
            Query::select()
                .expr(Expr::col(Alias::new("tenant_id")).count())
                .from(Alias::new(TENANT_KEYS))
                .to_owned(),
            Query::select()
                .expr(Expr::col(Alias::new("tenant_id")).count())
                .from(Alias::new(DATA_KEYS))
                // Danh sách cho phép, không phải danh sách cấm: loại khoá thêm sau này (retention…) mặc định bị giữ.
                .and_where(Expr::col(Alias::new("kind")).is_not_in(["chain", "sign"]))
                .to_owned(),
        ];
        for count in checks {
            // Không đọc được số đếm thì dừng, không bỏ bảng (đóng khi lỗi).
            let rows = match manager.get_connection().query_one(&count).await? {
                Some(row) => row.try_get_by_index::<i64>(0)?,
                None => 0,
            };
            if rows > 0 {
                return Err(DbErr::Custom(format!(
                    "{rows} tenant or data key(s) are still stored: rolling back would lose the data \
                     encrypted with them for good"
                )));
            }
        }
        manager.drop_table(Table::drop().table(Alias::new(DATA_KEYS)).to_owned()).await?;
        manager.drop_table(Table::drop().table(Alias::new(TENANT_KEYS)).to_owned()).await
    }
}
