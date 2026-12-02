//! `plans_signup` và `plans_provisioning`: cột khách vừa tạo đổi tên `tenant_id` → `created_tenant_id`. Hai bảng là
//! hàng đợi của mặt điều khiển, không thuộc khách nào: khách chỉ có sau khi cấp phát xong, nên cột cho phép null. Tên
//! `tenant_id` ở lớp `db` của kernel nghĩa là "dòng thuộc khách này" (không null, mọi câu lọc theo nó); bảng
//! control-plane có cột khách cho phép null đặt tên khác. Không có index nào trên cột này. Trước 1.0: đổi tên thẳng
//! (SQLite từ 3.25 và Postgres đều có `RENAME COLUMN`); `down` đổi lại.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0018_created_tenant"
    }
}

const TABLES: [&str; 2] = ["plans_signup", "plans_provisioning"];

async fn rename(manager: &SchemaManager<'_>, from: &str, to: &str) -> Result<(), DbErr> {
    for table in TABLES {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new(table))
                    .rename_column(Alias::new(from), Alias::new(to))
                    .to_owned(),
            )
            .await?;
    }
    Ok(())
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        rename(manager, "tenant_id", "created_tenant_id").await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        rename(manager, "created_tenant_id", "tenant_id").await
    }
}
