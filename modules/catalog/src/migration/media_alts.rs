//! m0017: `alt` của ảnh sản phẩm theo ngôn ngữ. `catalog_product_media.alt` giữ nghĩa bản
//! ngôn ngữ mặc định; bản ghi đè theo ngôn ngữ nằm ở đây.

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{index, table};

pub(super) struct CreateMediaAlts;

impl autoxide_kernel::migration::Migration for CreateMediaAlts {
    fn name(&self) -> &'static str {
        "m0017_media_alts"
    }

    fn up(&self, plan: &mut Plan) {
        let mut alts = table("catalog_product_media_alts");
        alts = alts
            .column(schema::uuid("product_id"))
            .column(schema::uuid("media_id"))
            .column(schema::string_len("locale", 16))
            .column(schema::string_len("alt", 500))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(alts);
        index(
            plan,
            "catalog_product_media_alts",
            "catalog_product_media_alts_uq",
            &["tenant_id", "product_id", "media_id", "locale"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_product_media_alts");
    }
}
