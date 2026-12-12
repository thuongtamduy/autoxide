//! Indexes for the list of deliveries of every endpoint (`GET /api/v1/webhooks/deliveries`): newest first, optionally
//! filtered by status or event name. Each index ends in `id` (the sort key, a UUIDv7), so a page reads the index
//! in order and stops at the limit.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

/// Name, filter column of each index. The unfiltered list and the `endpoint_id` filter use
/// `webhooks_delivery_endpoint_idx` and the primary key.
const INDEXES: [(&str, &str); 2] = [
    ("webhooks_delivery_status_idx", "status"),
    ("webhooks_delivery_event_name_idx", "event_name"),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_delivery_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        // Không lọc gì: duyệt theo `(tenant_id, id)`.
        plan.create_index(
            Index::new("webhooks_delivery_tenant_list_idx")
                .on("webhooks_delivery", ["tenant_id", "id"]),
        );
        for (name, column) in INDEXES {
            plan.create_index(
                Index::new(name).on("webhooks_delivery", ["tenant_id", column, "id"]),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (name, _) in INDEXES {
            plan.drop_index(name, "webhooks_delivery");
        }
        plan.drop_index("webhooks_delivery_tenant_list_idx", "webhooks_delivery");
    }
}
