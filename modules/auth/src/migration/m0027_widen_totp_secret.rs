//! Cột `secret` của `auth_totp` thành `text` (bước 33 B12): secret đã mã hoá (`sealed:v1:…`) dài
//! hơn 64 ký tự. SQLite không giới hạn độ dài `varchar` nên không phải làm gì; Postgres đổi kiểu
//! cột (`ALTER TABLE … ALTER COLUMN … TYPE`), giữ dữ liệu.

use autoxide_kernel::migration::prelude::sea_orm::DbBackend;
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0027_widen_totp_secret"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if manager.get_database_backend() != DbBackend::Postgres {
            return Ok(());
        }
        manager
            .alter_table(
                Table::alter()
                    .table("auth_totp")
                    .modify_column(ColumnDef::new("secret").text().not_null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if manager.get_database_backend() != DbBackend::Postgres {
            return Ok(());
        }
        // Chỉ chạy được khi secret đã về chữ thường (upgrade `u0001` đã `down`).
        manager
            .alter_table(
                Table::alter()
                    .table("auth_totp")
                    .modify_column(ColumnDef::new("secret").string_len(64).not_null())
                    .to_owned(),
            )
            .await
    }
}
