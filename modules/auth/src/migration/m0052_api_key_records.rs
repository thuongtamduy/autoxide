//! API key "chỉ bản ghi đã chọn" (bước 54 P4): cờ `records_only`; bản ghi của key nằm trong `kernel_shares`
//! (`subject_kind = api_key`). Key có từ trước không rào theo bản ghi.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0052_api_key_records"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let column = schema::boolean("records_only").default(false).to_owned();
        manager
            .alter_table(Table::alter().table("auth_api_key").add_column(column).to_owned())
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter().table("auth_api_key").drop_column("records_only").to_owned(),
            )
            .await
    }
}
