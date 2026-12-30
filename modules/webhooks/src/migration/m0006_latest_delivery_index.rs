//! The index behind each endpoint's latest delivery (`GET /api/v1/webhooks`) now ends in `id`, the tie-breaker of
//! that query: `(tenant_id, endpoint_id, created_at, id)` replaces `(tenant_id, endpoint_id, created_at)`.
//!
//! Without `id` neither database could answer the query from the index alone. SQLite sorted the ties in a temporary
//! B-tree for every endpoint of the page; PostgreSQL could walk the index of `created_at` backwards instead and read
//! the whole table for an endpoint that has no recent delivery.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "webhooks_delivery";
const OLD: &str = "webhooks_delivery_endpoint_created_idx";
const NEW: &str = "webhooks_delivery_endpoint_latest_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_latest_delivery_index"
    }

    fn up(&self, plan: &mut Plan) {
        // Tạo mới trước, bỏ cũ sau: lúc nào cũng có một index bắt đầu bằng `(tenant_id, endpoint_id, created_at)`.
        plan.create_index(
            Index::new(NEW).on(TABLE, ["tenant_id", "endpoint_id", "created_at", "id"]),
        );
        plan.drop_index(OLD, TABLE);
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(Index::new(OLD).on(TABLE, ["tenant_id", "endpoint_id", "created_at"]));
        plan.drop_index(NEW, TABLE);
    }
}
