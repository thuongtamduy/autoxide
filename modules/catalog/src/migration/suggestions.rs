//! m0016: bản nháp AI cho mô tả và SEO của sản phẩm (`catalog_suggestions`). Bản nháp
//! không bao giờ tự áp: người duyệt áp (`applied`) hay bỏ (`discarded`).

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{index, table};

pub(super) struct CreateSuggestions;

impl autoxide_kernel::migration::Migration for CreateSuggestions {
    fn name(&self) -> &'static str {
        "m0016_suggestions"
    }

    fn up(&self, plan: &mut Plan) {
        let mut suggestions = table("catalog_suggestions");
        suggestions = suggestions
            .column(schema::uuid("product_id"))
            .column(schema::string_len("locale", 16))
            // JSON: `short_description`, `description`, `meta_title`, `meta_description`.
            .column(schema::text("fields"))
            .column(schema::string_len("status", 16))
            .column(schema::string_len("model", 120))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("decided_at"));
        plan.create_table(suggestions);
        index(
            plan,
            "catalog_suggestions",
            "catalog_suggestions_product_idx",
            &["tenant_id", "product_id", "created_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_suggestions");
    }
}
