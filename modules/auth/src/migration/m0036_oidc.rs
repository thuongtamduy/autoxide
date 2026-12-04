//! Đăng nhập qua nhà cung cấp danh tính (bước 40 P3): nhà cung cấp của khách và liên kết tài khoản
//! với danh tính ở đó. Bảng cấp khách (bước 33): khoá chính `(tenant_id, id)`. Không foreign key —
//! liên kết xoá cùng tài khoản / nhà cung cấp trong transaction của lệnh xoá.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0036_oidc"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_oidc_provider")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::string_len("slug", 64))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("name", 100))
                .column(schema::string_len_null("issuer", 255))
                .column(schema::string_len("client_id", 255))
                // `sealed:v1:<key_id>:…` (AEAD); rỗng khi client công khai.
                .column(schema::text("client_secret"))
                .column(schema::string_len("scopes", 255))
                // JSON: mảng chuỗi.
                .column(schema::text("redirect_uris"))
                .column(schema::text_null("allowed_email_domains"))
                .column(schema::boolean("allow_signup"))
                .column(schema::string_len("realm", 16))
                .column(schema::uuid_null("default_org_id"))
                .column(schema::uuid_null("default_role_id"))
                .column(schema::boolean("enabled"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_oidc_provider_slug_unique")
                .on("auth_oidc_provider", ["tenant_id", "slug"]),
        );
        plan.create_table(
            Table::new("auth_identity")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("user_id"))
                .column(schema::uuid("provider_id"))
                .column(schema::string_len("subject", 255))
                .column(schema::string_len_null("email", 320))
                .column(schema::boolean("email_verified"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("last_login_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("auth_identity_subject_unique")
                .on("auth_identity", ["tenant_id", "provider_id", "subject"]),
        );
        plan.create_index(
            Index::new("auth_identity_user_idx").on("auth_identity", ["tenant_id", "user_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_identity");
        plan.drop_table("auth_oidc_provider");
    }
}
