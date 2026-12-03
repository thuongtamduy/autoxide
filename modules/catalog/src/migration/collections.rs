//! m0011: bộ sưu tập sản phẩm (bước 55 mục 3): chọn tay (có thứ tự) hay theo quy tắc, có trang
//! công khai theo slug và ngôn ngữ.
//!
//! - `catalog_collections`: nút sở hữu, loại, quy tắc (JSON đã kiểm), kiểu sắp, ảnh, trạng thái,
//!   khung giờ.
//! - `catalog_collection_texts`: tiêu đề, slug, mô tả, SEO theo ngôn ngữ; slug không trùng trong
//!   một ngôn ngữ của khách.
//! - `catalog_collection_items`: sản phẩm chọn tay và thứ tự.

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{index, table};

pub(super) struct CreateCollections;

impl autoxide_kernel::migration::Migration for CreateCollections {
    fn name(&self) -> &'static str {
        "m0011_collections"
    }

    fn up(&self, plan: &mut Plan) {
        let mut collections = table("catalog_collections");
        collections = collections
            .column(schema::uuid("org_id"))
            .column(schema::string_len("kind", 16))
            .column(schema::text("rules"))
            .column(schema::string_len("sort", 16))
            .column(schema::uuid_null("media_id"))
            .column(schema::string_len("status", 16))
            .column(schema::timestamp_with_time_zone_null("starts_at"))
            .column(schema::timestamp_with_time_zone_null("ends_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(collections);
        let t = "catalog_collections";
        index(plan, t, "catalog_collections_status_idx", &["tenant_id", "status", "id"], false);
        index(plan, t, "catalog_collections_org_idx", &["tenant_id", "org_id", "id"], false);
        let mut texts = table("catalog_collection_texts");
        texts = texts
            .column(schema::uuid("collection_id"))
            .column(schema::string_len("locale", 35))
            .column(schema::string_len("title", 200))
            .column(schema::string_len("slug", 200))
            .column(schema::text("description"))
            .column(schema::string_len("meta_title", 200))
            .column(schema::string_len("meta_description", 500));
        plan.create_table(texts);
        let t = "catalog_collection_texts";
        index(
            plan,
            t,
            "catalog_collection_texts_slug_unique",
            &["tenant_id", "locale", "slug"],
            true,
        );
        index(
            plan,
            t,
            "catalog_collection_texts_locale_unique",
            &["tenant_id", "collection_id", "locale"],
            true,
        );
        let mut items = table("catalog_collection_items");
        items = items
            .column(schema::uuid("collection_id"))
            .column(schema::uuid("product_id"))
            .column(schema::integer("position"));
        plan.create_table(items);
        let t = "catalog_collection_items";
        index(
            plan,
            t,
            "catalog_collection_items_unique",
            &["tenant_id", "collection_id", "product_id"],
            true,
        );
        index(
            plan,
            t,
            "catalog_collection_items_position_idx",
            &["tenant_id", "collection_id", "position", "product_id"],
            false,
        );
        index(plan, t, "catalog_collection_items_product_idx", &["tenant_id", "product_id"], false);
    }

    fn down(&self, plan: &mut Plan) {
        for name in ["catalog_collection_items", "catalog_collection_texts", "catalog_collections"]
        {
            plan.drop_table(name);
        }
    }
}
