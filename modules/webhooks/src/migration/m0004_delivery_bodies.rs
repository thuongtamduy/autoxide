//! Short-lived delivery bodies and the replay of skipped deliveries: `webhooks_delivery.body_kept_since` (from when the
//! body is no longer needed; the daily cleanup removes the body some days later), its sweep index, and the index of
//! one endpoint's deliveries in one status (`recover`, `replay-skipped`, the list filtered by endpoint and status).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_delivery_bodies"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("webhooks_delivery")
                .add_column(schema::timestamp_with_time_zone_null("body_kept_since")),
        );
        // Lần gửi đã xong từ trước: thân hết cần từ lần thử cuối (không có thì lúc tạo). Câu chạy nguyên trên cả hai
        // database (chép cột, không tính ngày).
        plan.sql(
            "UPDATE webhooks_delivery SET body_kept_since = COALESCE(last_attempt_at, created_at) \
             WHERE status <> 'pending'",
        );
        // Lịch dọn (quét mọi khách) tìm thân quá hạn theo cột này; thân đã xoá thì cột về `NULL`, không bị quét lại.
        plan.create_index(
            Index::new("webhooks_delivery_body_sweep_idx")
                .on("webhooks_delivery", ["body_kept_since"]),
        );
        plan.create_index(
            Index::new("webhooks_delivery_endpoint_status_idx")
                .on("webhooks_delivery", ["tenant_id", "endpoint_id", "status", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("webhooks_delivery_endpoint_status_idx", "webhooks_delivery");
        plan.drop_index("webhooks_delivery_body_sweep_idx", "webhooks_delivery");
        plan.alter_table(Alter::table("webhooks_delivery").drop_column("body_kept_since"));
    }
}
