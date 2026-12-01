//! Đổi token cho agent (RFC 8693, bước 71 G4, D-20261128-agent-token-exchange): grant con sinh từ access token của một
//! grant đã duyệt — hẹp quyền hơn, sống ngắn, thu hồi theo grant cha. `parent_grant_id` NULL: grant do người duyệt.
//! `actor_name`: tên agent nhận token con (chưa tin, chỉ để hiển thị và ghi nhật ký).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0050_oauth_exchange"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // SQLite chỉ thêm được một cột mỗi lệnh `ALTER TABLE`.
        manager
            .alter_table(
                Table::alter()
                    .table("auth_oauth_grants")
                    .add_column(schema::uuid_null("parent_grant_id"))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table("auth_oauth_grants")
                    .add_column(schema::string_len_null("actor_name", 100))
                    .to_owned(),
            )
            .await?;
        // Thu hồi dây chuyền và đếm grant con còn sống của một grant cha.
        manager
            .create_index(
                Index::create()
                    .name("auth_oauth_grants_parent_idx")
                    .table("auth_oauth_grants")
                    .col("tenant_id")
                    .col("parent_grant_id")
                    .col("id")
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_index(
                Index::drop()
                    .name("auth_oauth_grants_parent_idx")
                    .table("auth_oauth_grants")
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter().table("auth_oauth_grants").drop_column("actor_name").to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter().table("auth_oauth_grants").drop_column("parent_grant_id").to_owned(),
            )
            .await
    }
}
