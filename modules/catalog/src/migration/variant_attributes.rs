//! m0018: thuộc tính theo biến thể cho trang sản phẩm (website bán hàng, 16/11/2026): số người
//! dùng, trong hộp có gì, cách dùng… — cùng bộ thuộc tính khai theo danh mục, không viết cứng ngành.
//! Thuộc tính chữ có bản dịch theo ngôn ngữ (`texts`).

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{index, table};

pub(super) struct CreateVariantAttributes;

impl autoxide_kernel::migration::Migration for CreateVariantAttributes {
    fn name(&self) -> &'static str {
        "m0018_variant_attributes"
    }

    fn up(&self, plan: &mut Plan) {
        let mut rows = table("catalog_variant_attributes");
        rows = rows
            .column(schema::uuid("product_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::uuid("attribute_id"))
            .column(schema::text_null("value_text"))
            .column(schema::big_integer_null("value_integer"))
            .column(schema::boolean_null("value_boolean"))
            .column(schema::date_null("value_date"))
            .column(schema::uuid_null("option_id"))
            // JSON `{ngôn ngữ: chữ}` cho thuộc tính kiểu chữ; `value_text` là bản ngôn ngữ mặc định.
            .column(schema::text_null("texts"));
        plan.create_table(rows);
        index(
            plan,
            "catalog_variant_attributes",
            "catalog_variant_attributes_variant_idx",
            &["tenant_id", "variant_id", "attribute_id"],
            false,
        );
        index(
            plan,
            "catalog_variant_attributes",
            "catalog_variant_attributes_product_idx",
            &["tenant_id", "product_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_variant_attributes");
    }
}
