//! m0010: từ đồng nghĩa theo khách cho tìm và gợi ý tìm; index cho sắp theo điểm đánh giá
//! và đếm theo người bán trên storefront.

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{index, table};

pub(super) struct CreateSearch;

impl autoxide_kernel::migration::Migration for CreateSearch {
    fn name(&self) -> &'static str {
        "m0010_search"
    }

    fn up(&self, plan: &mut Plan) {
        // Một nhóm từ đồng nghĩa một dòng: `terms` là JSON danh sách từ đã bỏ dấu, chữ thường.
        let mut synonyms = table("catalog_synonyms");
        synonyms = synonyms
            .column(schema::integer("position"))
            .column(schema::text("terms"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(synonyms);
        index(
            plan,
            "catalog_synonyms",
            "catalog_synonyms_position_idx",
            &["tenant_id", "position"],
            false,
        );
        let t = "catalog_storefront_entries";
        index(
            plan,
            t,
            "catalog_storefront_rating_idx",
            &["tenant_id", "org_id", "visible", "rating_x100", "product_id"],
            false,
        );
        index(
            plan,
            t,
            "catalog_storefront_owner_idx",
            &["tenant_id", "org_id", "visible", "owner_org_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for name in ["catalog_storefront_owner_idx", "catalog_storefront_rating_idx"] {
            plan.drop_index(name, "catalog_storefront_entries");
        }
        plan.drop_table("catalog_synonyms");
    }
}
