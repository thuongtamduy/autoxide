//! m0020: lần tạo sản phẩm nháp từ ảnh bằng AI (`catalog_image_drafts`). Trạng thái một chiều:
//! `queued` → `running` → `succeeded` (có `product_id`) / `failed` (có `error_code`).

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{index, table};

pub(super) struct CreateImageDrafts;

impl autoxide_kernel::migration::Migration for CreateImageDrafts {
    fn name(&self) -> &'static str {
        "m0020_image_drafts"
    }

    fn up(&self, plan: &mut Plan) {
        let mut drafts = table("catalog_image_drafts");
        drafts = drafts
            .column(schema::uuid("org_id"))
            // JSON: ID ảnh trong `media`, theo thứ tự gửi.
            .column(schema::text("media_ids"))
            .column(schema::string_len("locale", 35))
            .column(schema::uuid_null("category_id"))
            .column(schema::string_len("tax_category", 64))
            .column(schema::string_len("status", 16))
            .column(schema::uuid_null("product_id"))
            .column(schema::string_len_null("error_code", 120))
            .column(schema::string_len_null("model", 120))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("finished_at"));
        plan.create_table(drafts);
        index(
            plan,
            "catalog_image_drafts",
            "catalog_image_drafts_created_idx",
            &["tenant_id", "created_by", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_image_drafts");
    }
}
