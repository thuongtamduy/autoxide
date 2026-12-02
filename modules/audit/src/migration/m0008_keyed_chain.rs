//! Chuỗi băm có khoá `audit-v2` (bước 71 G16): mỗi dòng mới ghi id khoá đã ký (`audit_entry.chain_key_id`);
//! đầu chuỗi giữ điểm chuyển (`v2_from`: số thứ tự đầu tiên ký bằng khoá), id khoá và chữ ký của chính nó
//! (`audit_chain.key_id`, `audit_chain.mac`). Dòng `v1` giữ nguyên. Ký đầu chuỗi có sẵn là việc của data upgrade
//! `u0001_sign_chain_heads` chạy ngay sau.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0008_keyed_chain"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("audit_entry")
                    .add_column(schema::uuid_null("chain_key_id"))
                    .to_owned(),
            )
            .await?;
        // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
        for column in [
            schema::big_integer_null("v2_from"),
            schema::uuid_null("key_id"),
            schema::string_len_null("mac", 64),
        ] {
            manager
                .alter_table(
                    Table::alter().table("audit_chain").add_column(column.to_owned()).to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for column in ["mac", "key_id", "v2_from"] {
            manager
                .alter_table(Table::alter().table("audit_chain").drop_column(column).to_owned())
                .await?;
        }
        manager
            .alter_table(Table::alter().table("audit_entry").drop_column("chain_key_id").to_owned())
            .await
    }
}
