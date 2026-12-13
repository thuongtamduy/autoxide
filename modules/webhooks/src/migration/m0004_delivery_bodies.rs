//! Short-lived delivery bodies and the replay of skipped deliveries: `webhooks_delivery.body_kept_since` (from when the
//! body is no longer needed; the daily cleanup removes the body some days later), its sweep index, the index of one
//! endpoint's deliveries in one status (`recover`, `replay-skipped`, the list filtered by endpoint and status), and
//! what a delivery was decided on: the event's unit (`event_org_id`) and the endpoint's version (`endpoint_version`),
//! so a delivery sent after the endpoint changed is checked again against its current owner and events.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_delivery_bodies"
    }

    fn up(&self, plan: &mut Plan) {
        // Một thao tác mỗi `Alter` (SQLite).
        for column in [
            schema::timestamp_with_time_zone_null("body_kept_since"),
            schema::uuid_null("event_org_id"),
            schema::timestamp_with_time_zone_null("endpoint_version"),
        ] {
            plan.alter_table(Alter::table("webhooks_delivery").add_column(column));
        }
        // Không chép cột cho dòng cũ ở đây (một câu UPDATE cả bảng lớn giữ khoá lâu): dòng đã xong mà `body_kept_since`
        // còn `NULL` (ghi trước bản này, hay máy chủ bản cũ ghi trong lúc nâng cấp dần) do lịch dọn xử lý, theo mốc
        // lần thử cuối (`cleanup`).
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
        for column in ["endpoint_version", "event_org_id", "body_kept_since"] {
            plan.alter_table(Alter::table("webhooks_delivery").drop_column(column));
        }
    }
}
