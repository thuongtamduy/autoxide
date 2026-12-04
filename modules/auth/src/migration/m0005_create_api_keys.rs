//! Bảng API key: `auth_api_key` và permission của từng key (`auth_api_key_permission`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_create_api_keys"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_api_key")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("name", 100))
                // Vài ký tự đầu của key (`axk_` + 8 ký tự) để người dùng nhận ra key nào
                // là key nào; không đủ để đoán phần còn lại.
                .column(schema::string_len("prefix", 16))
                // SHA-256 của key (base64url). Không lưu key gốc.
                .column(schema::string_len("key_hash", 64))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::timestamp_with_time_zone_null("last_used_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .foreign_key(
                    ForeignKey::new("auth_api_key_user_fk")
                        .from("auth_api_key", ["user_id"])
                        .to("auth_user", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_table(
            Table::new("auth_api_key_permission")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("api_key_id"))
                .column(schema::string_len("permission", 200))
                .foreign_key(
                    ForeignKey::new("auth_api_key_permission_key_fk")
                        .from("auth_api_key_permission", ["api_key_id"])
                        .to("auth_api_key", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        plan.create_index(
            Index::unique("auth_api_key_hash_unique").on("auth_api_key", ["key_hash"]),
        );
        plan.create_index(Index::new("auth_api_key_user_idx").on("auth_api_key", ["user_id"]));
        plan.create_index(
            Index::unique("auth_api_key_permission_unique")
                .on("auth_api_key_permission", ["api_key_id", "permission"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_api_key_permission");
        plan.drop_table("auth_api_key");
    }
}
