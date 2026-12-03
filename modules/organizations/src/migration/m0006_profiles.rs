//! Hồ sơ công khai của nút (bước 34 mục 7): tên hiển thị, địa chỉ (theo quy ước của
//! module `address`), giờ mở cửa, ngày đặc biệt, nhận hàng tại quầy, ảnh bìa. Một bảng riêng: nút
//! không có cửa hàng (vùng, kho) không mang cột trống.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_profiles"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("organizations_profile")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::boolean("public").default(false))
                .column(schema::integer("position").default(0))
                .column(schema::string_len_null("display_name", 200))
                .column(schema::string_len_null("address_country", 2))
                .column(schema::string_len_null("address_province_code", 10))
                .column(schema::string_len_null("address_province_name", 200))
                .column(schema::string_len_null("address_commune_code", 10))
                .column(schema::string_len_null("address_commune_name", 200))
                .column(schema::string_len_null("address_line", 300))
                // JSON đã kiểm.
                .column(schema::text("opening_hours"))
                .column(schema::text("special_days"))
                .column(schema::boolean("pickup").default(false))
                .column(schema::uuid_null("cover_media_id"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "org_id"]),
        );
        plan.create_index(
            Index::new("organizations_profile_public_idx")
                .on("organizations_profile", ["tenant_id", "public", "position"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("organizations_profile");
    }
}
