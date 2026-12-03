//! Đánh giá sau mua: `orders_reviews`, phiếu "hữu ích"
//! (`orders_review_votes`), bản nháp tóm tắt AI (`orders_review_summaries`), thống kê sao theo sản
//! phẩm (`orders_review_stats`). Chống bom hàng COD: kết quả giao của từng đơn theo khoá
//! liên hệ (`orders_delivery_outcomes`), quy tắc có ngày hiệu lực (`orders_cod_rules`), danh sách
//! chặn có lý do và hạn (`orders_cod_blocks`). Mọi index có `tenant_id` đứng đầu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::index;

pub(crate) struct Migration;

const TABLES: [&str; 7] = [
    "orders_cod_blocks",
    "orders_cod_rules",
    "orders_delivery_outcomes",
    "orders_review_stats",
    "orders_review_summaries",
    "orders_review_votes",
    "orders_reviews",
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_reviews_risk"
    }

    fn up(&self, plan: &mut Plan) {
        reviews(plan);
        risk(plan);
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}

fn reviews(plan: &mut Plan) {
    plan.create_table(
        Table::new("orders_reviews")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            // Nút bán của đơn.
            .column(schema::uuid("org_id"))
            .column(schema::uuid("order_id"))
            .column(schema::uuid("order_line_id"))
            .column(schema::uuid("product_id"))
            .column(schema::uuid("variant_id"))
            .column(schema::uuid("author_user_id"))
            .column(schema::integer("rating"))
            .column(schema::text("body"))
            // JSON: danh sách ID ảnh của `media` (tối đa 6).
            .column(schema::text("media_ids"))
            .column(schema::boolean("has_media"))
            // `published`, `hidden`.
            .column(schema::string_len("status", 16))
            // Mã của danh sách `orders.review_hidden`.
            .column(schema::string_len_null("hidden_reason", 64))
            .column(schema::uuid_null("hidden_by"))
            .column(schema::timestamp_with_time_zone_null("hidden_at"))
            .column(schema::text_null("reply"))
            .column(schema::uuid_null("replied_by"))
            .column(schema::timestamp_with_time_zone_null("replied_at"))
            .column(schema::integer("helpful_count"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    let t = "orders_reviews";
    index(plan, t, "orders_reviews_line_key", &["tenant_id", "order_line_id"], true);
    index(
        plan,
        t,
        "orders_reviews_product_idx",
        &["tenant_id", "product_id", "status", "id"],
        false,
    );
    index(
        plan,
        t,
        "orders_reviews_helpful_idx",
        &["tenant_id", "product_id", "status", "helpful_count", "id"],
        false,
    );
    index(plan, t, "orders_reviews_org_idx", &["tenant_id", "org_id", "created_at"], false);
    index(plan, t, "orders_reviews_author_idx", &["tenant_id", "author_user_id"], false);
    plan.create_table(
        Table::new("orders_review_votes")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("review_id"))
            .column(schema::uuid("user_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "review_id", "user_id"]),
    );
    index(
        plan,
        "orders_review_votes",
        "orders_review_votes_user_idx",
        &["tenant_id", "user_id"],
        false,
    );
    plan.create_table(
        Table::new("orders_review_summaries")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("product_id"))
            .column(schema::string_len("locale", 8))
            // Bản đang công khai: `<product>:<locale>`; NULL với bản khác (unique có NULL).
            .column(schema::string_len_null("approved_key", 60))
            .column(schema::text_null("body"))
            // JSON: chủ đề người mua hay nhắc.
            .column(schema::text("themes"))
            // `pending`, `draft`, `approved`, `rejected`, `superseded`, `failed`.
            .column(schema::string_len("status", 16))
            .column(schema::integer("source_review_count"))
            .column(schema::string_len_null("model", 100))
            .column(schema::uuid("requested_by"))
            .column(schema::timestamp_with_time_zone_null("generated_at"))
            .column(schema::uuid_null("reviewed_by"))
            .column(schema::timestamp_with_time_zone_null("reviewed_at"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    let t = "orders_review_summaries";
    index(plan, t, "orders_review_summaries_approved_key", &["tenant_id", "approved_key"], true);
    index(plan, t, "orders_review_summaries_product_idx", &["tenant_id", "product_id"], false);
    plan.create_table(
        Table::new("orders_review_stats")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("product_id"))
            .column(schema::big_integer("review_count"))
            .column(schema::big_integer("rating_sum"))
            .column(schema::big_integer("count_1"))
            .column(schema::big_integer("count_2"))
            .column(schema::big_integer("count_3"))
            .column(schema::big_integer("count_4"))
            .column(schema::big_integer("count_5"))
            .column(schema::big_integer("media_count"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .primary_key(["tenant_id", "product_id"]),
    );
}

fn risk(plan: &mut Plan) {
    plan.create_table(
        autoxide_kernel::migration::Table::new("orders_delivery_outcomes")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("order_id"))
            // Khoá liên hệ của số người mua (`SecretKey::phone_key`) — không lưu số.
            .column(schema::string_len("buyer_key", 64))
            // `delivered`, `failed`, `refused`.
            .column(schema::string_len("outcome", 16))
            .column(schema::timestamp_with_time_zone("recorded_at"))
            .primary_key(["tenant_id", "order_id"]),
    );
    index(
        plan,
        "orders_delivery_outcomes",
        "orders_delivery_outcomes_buyer_idx",
        &["tenant_id", "buyer_key", "outcome"],
        false,
    );
    plan.create_table(
        autoxide_kernel::migration::Table::new("orders_cod_rules")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::integer("min_orders"))
            // Tỉ lệ giao không thành (thất bại + từ chối) tối đa, phần vạn.
            .column(schema::integer("max_fail_ratio_bp"))
            .column(schema::big_integer_null("max_order_value_minor"))
            .column(schema::string_len_null("currency", 3))
            // `require_prepayment`.
            .column(schema::string_len("action", 32))
            .column(schema::timestamp_with_time_zone("effective_from"))
            .column(schema::timestamp_with_time_zone_null("effective_to"))
            .column(schema::uuid("created_by"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    index(
        plan,
        "orders_cod_rules",
        "orders_cod_rules_org_idx",
        &["tenant_id", "org_id", "effective_from"],
        false,
    );
    plan.create_table(
        autoxide_kernel::migration::Table::new("orders_cod_blocks")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("buyer_key", 64))
            // Mã của danh sách `orders.cod_block`.
            .column(schema::string_len("reason_code", 64))
            .column(schema::string_len_null("note", 1000))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .column(schema::uuid("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::uuid_null("lifted_by"))
            .column(schema::timestamp_with_time_zone_null("lifted_at")),
    );
    index(
        plan,
        "orders_cod_blocks",
        "orders_cod_blocks_buyer_idx",
        &["tenant_id", "buyer_key", "expires_at"],
        false,
    );
}
