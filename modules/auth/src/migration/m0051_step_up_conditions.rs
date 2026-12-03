//! Xác thực lại mạnh và điều kiện trên gán role (bước 54 P5):
//!
//! - `auth_refresh_token.authenticated_acr`: lần xác thực gần nhất của phiên có dùng yếu tố thứ hai hay passkey
//!   không (`mfa` / `pwd`, như `acr` của RFC 9470). Phiên có từ trước: NULL — đọc là `pwd`.
//! - `auth_user_role.conditions`: điều kiện theo ngữ cảnh của membership (dải IP, khung giờ), JSON; NULL là không
//!   điều kiện. Không cần index: chỉ đọc cùng dòng membership trong câu nạp quyền.
//!
//! SQLite chỉ nhận một cột mỗi lệnh `ALTER TABLE`: hai lệnh riêng.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0051_step_up_conditions"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("auth_refresh_token")
                    .add_column(schema::string_len_null("authenticated_acr", 8))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table("auth_user_role")
                    .add_column(schema::text_null("conditions"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter().table("auth_user_role").drop_column("conditions").to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table("auth_refresh_token")
                    .drop_column("authenticated_acr")
                    .to_owned(),
            )
            .await
    }
}
