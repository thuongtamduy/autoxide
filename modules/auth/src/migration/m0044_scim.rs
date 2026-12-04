//! Đồng bộ nhân viên qua SCIM 2.0 (bước 66): token SCIM của khách và liên kết tài
//! khoản nhân sự với người dùng ở hệ thống danh tính của khách (Entra ID, Okta, Google). Bảng cấp
//! khách: khoá chính `(tenant_id, id)`. Không foreign key — liên kết xoá cùng tài khoản trong
//! transaction của lệnh xoá (như `auth_identity`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0044_scim"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_scim_tokens")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::string_len("name", 100))
                // Phần nhận diện để người quản trị nhận ra token (`axscim1_…abcd`).
                .column(schema::string_len("prefix", 32))
                // SHA-256 của token: lộ bảng cũng không dùng được token.
                .column(schema::string_len("token_hash", 64))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("last_used_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_scim_tokens_hash_unique")
                .on("auth_scim_tokens", ["tenant_id", "token_hash"]),
        );
        plan.create_table(
            Table::new("auth_scim_users")
                .column(schema::uuid("tenant_id"))
                // Chính ID tài khoản (`auth_user.id`): một tài khoản một liên kết.
                .column(schema::uuid("id"))
                .column(schema::string_len("user_name", 255))
                // `userName` viết thường: unique và lọc không phân biệt hoa thường (RFC 7643).
                .column(schema::string_len("user_name_key", 255))
                .column(schema::string_len_null("external_id", 255))
                // `externalId` viết thường, cho lọc `co` / `sw` / `ew` như nhau trên hai database.
                .column(schema::string_len_null("external_key", 255))
                .column(schema::string_len_null("given_name", 200))
                .column(schema::string_len_null("family_name", 200))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_scim_users_user_name_unique")
                .on("auth_scim_users", ["tenant_id", "user_name_key"]),
        );
        // NULL không đụng nhau trên cả SQLite và Postgres: nhiều người chưa có `externalId`.
        plan.create_index(
            Index::unique("auth_scim_users_external_id_unique")
                .on("auth_scim_users", ["tenant_id", "external_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_scim_users");
        plan.drop_table("auth_scim_tokens");
    }
}
