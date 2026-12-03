//! Vị trí hiển thị và banner (bước 55).
//!
//! - `content_placements`: vị trí theo khoá (vd `home_hero`) của cả khách, mang kiểu hiển thị, cỡ
//!   ảnh, thiết bị, loại trang dùng được. Một khoá mỗi khách.
//! - `content_banners`: banner của một vị trí, thuộc một nút (`org_id`, gốc = mọi cửa hàng), có
//!   khung giờ, thứ tự, link tới địa chỉ hay đối tượng của sổ đối tượng (chỉ giữ loại và ID — không
//!   foreign key xuyên module).
//!
//! JSON (`display_settings`, `page_kinds`, `page_targets`) lưu trong `text`: chạy như nhau trên hai
//! database. Không enum của Postgres: chữ có kiểm ở service.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0021_banners"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_placements")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("key", 64))
                .column(schema::string_len("name", 120))
                .column(schema::string_len("description", 500))
                .column(schema::integer("max_items"))
                // `site` (website của khách); `seller_store` để dành cho gian hàng.
                .column(schema::string_len("audience", 16))
                .column(schema::string_len("display", 16))
                .column(schema::text("display_settings"))
                .column(schema::string_len("accepts", 8))
                .column(schema::integer_null("ratio_w"))
                .column(schema::integer_null("ratio_h"))
                .column(schema::integer_null("mobile_ratio_w"))
                .column(schema::integer_null("mobile_ratio_h"))
                .column(schema::integer_null("min_width"))
                .column(schema::integer_null("min_height"))
                .column(schema::string_len("devices", 8))
                .column(schema::text("page_kinds"))
                // Khoá trong bộ vị trí chuẩn, khi dòng do bộ đó gieo.
                .column(schema::string_len_null("preset_key", 64))
                .column(schema::boolean("active"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("content_placements_key_unique")
                .on("content_placements", ["tenant_id", "key"]),
        );
        plan.create_table(
            Table::new("content_banners")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("placement_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("locale", 35))
                .column(schema::string_len("kind", 8))
                .column(schema::string_len("title", 120))
                .column(schema::string_len("subtitle", 300))
                .column(schema::string_len("cta_label", 60))
                .column(schema::string_len_null("tone", 16))
                .column(schema::uuid_null("media_id"))
                .column(schema::uuid_null("mobile_media_id"))
                .column(schema::string_len("alt", 300))
                .column(schema::text("page_kinds"))
                .column(schema::text("page_targets"))
                // Link: `none`, `url` hay một loại của sổ đối tượng (vd `catalog.product`).
                .column(schema::string_len("link_kind", 64))
                .column(schema::string_len_null("link_url", 2048))
                .column(schema::string_len_null("link_id", 64))
                .column(schema::timestamp_with_time_zone_null("starts_at"))
                .column(schema::timestamp_with_time_zone_null("ends_at"))
                .column(schema::integer("position"))
                .column(schema::string_len("status", 16))
                .column(schema::boolean("ai_assisted"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Đọc công khai và danh sách theo vị trí: banner của một vị trí theo trạng thái, thứ tự.
        plan.create_index(
            Index::new("content_banners_placement_idx")
                .on("content_banners", ["tenant_id", "placement_id", "status", "position"]),
        );
        // Banner trỏ tới một đối tượng (vd ẩn khi chương trình khuyến mại kết thúc).
        plan.create_index(
            Index::new("content_banners_link_idx")
                .on("content_banners", ["tenant_id", "link_kind", "link_id"]),
        );
        // Danh sách theo khách sắp theo `id` và tách khách theo nút.
        plan.create_index(
            Index::new("content_banners_list_idx").on("content_banners", ["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("content_banners_org_idx")
                .on("content_banners", ["tenant_id", "org_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_banners");
        plan.drop_table("content_placements");
    }
}
