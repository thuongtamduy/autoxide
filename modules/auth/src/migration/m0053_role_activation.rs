//! Nâng quyền đúng lúc và tài khoản khẩn cấp (bước 54 P6):
//!
//! - `auth_user_role.eligible`: membership "đủ điều kiện" — chỉ có hiệu lực trong một lần kích hoạt còn hạn.
//! - `auth_role_activation_rules`: role nào kích hoạt được, tối đa bao lâu, có cần duyệt không.
//! - `auth_role_activations`: mỗi lần kích hoạt (lý do, thời lượng, trạng thái, yêu cầu duyệt).
//! - `auth_emergency_accounts`: tài khoản khẩn cấp (break-glass); mỗi lần đăng nhập ghi event.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0053_role_activation"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("auth_user_role")
                    .add_column(schema::boolean("eligible").default(false))
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("auth_role_activation_rules")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::uuid("role_id"))
                    .col(schema::integer("max_minutes"))
                    .col(schema::boolean("requires_approval"))
                    .col(schema::uuid_null("updated_by"))
                    .col(schema::timestamp_with_time_zone("updated_at"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("auth_role_activation_rules_role_unique")
                    .table("auth_role_activation_rules")
                    .col("tenant_id")
                    .col("role_id")
                    .unique()
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("auth_role_activations")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::uuid("user_id"))
                    .col(schema::uuid("role_id"))
                    .col(schema::uuid("org_id"))
                    .col(schema::string_len("reason", 500))
                    .col(schema::integer("minutes"))
                    .col(schema::string_len("status", 16))
                    .col(schema::uuid_null("approval_id"))
                    .col(schema::uuid_null("decided_by"))
                    .col(schema::timestamp_with_time_zone_null("starts_at"))
                    .col(schema::timestamp_with_time_zone_null("expires_at"))
                    .col(schema::timestamp_with_time_zone_null("ended_at"))
                    .col(schema::timestamp_with_time_zone("created_at"))
                    .to_owned(),
            )
            .await?;
        // Đường nóng (nạp quyền): lần kích hoạt đang có hiệu lực của một người.
        manager
            .create_index(
                Index::create()
                    .name("auth_role_activations_user_idx")
                    .table("auth_role_activations")
                    .col("tenant_id")
                    .col("user_id")
                    .col("status")
                    .col("id")
                    .to_owned(),
            )
            .await?;
        // Danh sách của quản trị (keyset theo id) và job quét hết hạn.
        manager
            .create_index(
                Index::create()
                    .name("auth_role_activations_list_idx")
                    .table("auth_role_activations")
                    .col("tenant_id")
                    .col("id")
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("auth_role_activations_sweep_idx")
                    .table("auth_role_activations")
                    .col("status")
                    .col("expires_at")
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("auth_emergency_accounts")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::uuid("user_id"))
                    .col(schema::uuid_null("created_by"))
                    .col(schema::timestamp_with_time_zone("created_at"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("auth_emergency_accounts_user_unique")
                    .table("auth_emergency_accounts")
                    .col("tenant_id")
                    .col("user_id")
                    .unique()
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("auth_emergency_accounts").to_owned()).await?;
        manager.drop_table(Table::drop().table("auth_role_activations").to_owned()).await?;
        manager.drop_table(Table::drop().table("auth_role_activation_rules").to_owned()).await?;
        manager
            .alter_table(Table::alter().table("auth_user_role").drop_column("eligible").to_owned())
            .await
    }
}
