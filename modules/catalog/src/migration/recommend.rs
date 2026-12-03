//! m0013: dữ liệu cho sắp bán chạy / đánh giá và gợi ý sản phẩm (B-c14):
//!
//! - `catalog_sold_products`: một dòng mỗi (đơn hoàn tất, sản phẩm) từ `orders.order_completed`;
//!   unique theo đơn nên nhận lại event không đếm hai lần.
//! - `catalog_product_stats`: số bán trong 90 ngày và tổng điểm đánh giá của sản phẩm — nguồn của
//!   cột `best_selling` / `rating_x100` trên storefront.
//! - `catalog_co_purchases`: "thường mua cùng" — số đơn chứa cả hai sản phẩm trong 90 ngày.
//! - `catalog_embeddings`: một vector mỗi (sản phẩm, ngôn ngữ) cho "sản phẩm tương tự".
//! - `catalog_similar_products`: danh sách sản phẩm tương tự tính sẵn lúc lập index, để đọc công
//!   khai không phải duyệt mọi vector.

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::{index, table};

pub(super) struct CreateRecommendations;

const TABLES: [&str; 5] = [
    "catalog_sold_products",
    "catalog_product_stats",
    "catalog_co_purchases",
    "catalog_embeddings",
    "catalog_similar_products",
];

impl autoxide_kernel::migration::Migration for CreateRecommendations {
    fn name(&self) -> &'static str {
        "m0013_recommendations"
    }

    fn up(&self, plan: &mut Plan) {
        let mut sold = table("catalog_sold_products");
        sold = sold
            .column(schema::uuid("order_id"))
            .column(schema::uuid("product_id"))
            .column(schema::big_integer("quantity"))
            .column(schema::timestamp_with_time_zone("completed_at"));
        plan.create_table(sold);
        let t = "catalog_sold_products";
        index(plan, t, "catalog_sold_order_uq", &["tenant_id", "order_id", "product_id"], true);
        index(
            plan,
            t,
            "catalog_sold_product_idx",
            &["tenant_id", "product_id", "completed_at"],
            false,
        );
        index(plan, t, "catalog_sold_completed_idx", &["tenant_id", "completed_at"], false);
        let mut stats = table("catalog_product_stats");
        stats = stats
            .column(schema::uuid("product_id"))
            .column(schema::big_integer("units_sold"))
            .column(schema::big_integer("rating_count"))
            .column(schema::big_integer("rating_sum"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(stats);
        index(
            plan,
            "catalog_product_stats",
            "catalog_product_stats_uq",
            &["tenant_id", "product_id"],
            true,
        );
        let mut pairs = table("catalog_co_purchases");
        pairs = pairs
            .column(schema::uuid("product_id"))
            .column(schema::uuid("other_product_id"))
            .column(schema::big_integer("orders_count"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(pairs);
        index(
            plan,
            "catalog_co_purchases",
            "catalog_co_purchases_uq",
            &["tenant_id", "product_id", "other_product_id"],
            true,
        );
        index(
            plan,
            "catalog_co_purchases",
            "catalog_co_purchases_top_idx",
            &["tenant_id", "product_id", "orders_count"],
            false,
        );
        let mut vectors = table("catalog_embeddings");
        vectors = vectors
            .column(schema::uuid("product_id"))
            .column(schema::string_len("locale", 16))
            .column(schema::string_len("content_hash", 64))
            .column(schema::string_len("model", 120))
            .column(schema::integer("dimensions"))
            .column(schema::binary("vector"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(vectors);
        index(
            plan,
            "catalog_embeddings",
            "catalog_embeddings_uq",
            &["tenant_id", "product_id", "locale"],
            true,
        );
        index(
            plan,
            "catalog_embeddings",
            "catalog_embeddings_locale_idx",
            &["tenant_id", "locale", "model"],
            false,
        );
        let mut similar = table("catalog_similar_products");
        similar = similar
            .column(schema::uuid("product_id"))
            .column(schema::string_len("locale", 16))
            .column(schema::uuid("other_product_id"))
            .column(schema::integer("score"))
            .column(schema::timestamp_with_time_zone("updated_at"));
        plan.create_table(similar);
        index(
            plan,
            "catalog_similar_products",
            "catalog_similar_uq",
            &["tenant_id", "product_id", "locale", "other_product_id"],
            true,
        );
        index(
            plan,
            "catalog_similar_products",
            "catalog_similar_top_idx",
            &["tenant_id", "product_id", "locale", "score"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for name in TABLES.iter().rev() {
            plan.drop_table(*name);
        }
    }
}
