//! Load isolation between webhook endpoints: per-endpoint send slots (`webhooks_send_slot`), the endpoint's backoff
//! after failed attempts in a row (`webhooks_endpoint.failures`, `retry_after`) and the start of a delivery's retry
//! window (`webhooks_delivery.retry_from`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_endpoint_load"
    }

    fn up(&self, plan: &mut Plan) {
        // Mỗi cột một câu `ALTER`: SQLite chỉ thêm được một cột mỗi câu. `NOT NULL DEFAULT 0`: dòng cũ thành 0.
        plan.alter_table(
            Alter::table("webhooks_endpoint").add_column(schema::integer("failures").default(0)),
        );
        plan.alter_table(
            Alter::table("webhooks_endpoint")
                .add_column(schema::timestamp_with_time_zone_null("retry_after")),
        );
        // Mốc bắt đầu cửa sổ thử của lần gửi (tạo, gửi lại, mở lại); `NULL` (dòng cũ): lúc tạo.
        plan.alter_table(
            Alter::table("webhooks_delivery")
                .add_column(schema::timestamp_with_time_zone_null("retry_from")),
        );
        // Một dòng = một lần gửi đang chạy tới endpoint (chỗ số `slot`, từ 0). Dòng bị xoá khi lần gửi xong; tiến trình
        // chết giữa chừng thì dòng hết hạn ở `held_until` và chỗ được lấy lại.
        plan.create_table(
            Table::new("webhooks_send_slot")
                .column(schema::uuid("tenant_id"))
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("endpoint_id"))
                .column(schema::integer("slot"))
                // Mã của lần giữ chỗ: chỉ người giữ trả được chỗ.
                .column(schema::uuid("holder"))
                .column(schema::timestamp_with_time_zone("held_until"))
                .foreign_key(
                    ForeignKey::new("webhooks_send_slot_endpoint_fk")
                        .from("webhooks_send_slot", ["endpoint_id"])
                        .to("webhooks_endpoint", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        // Unique: hai lần gửi không giữ cùng một chỗ (`ON CONFLICT DO NOTHING` lúc lấy chỗ).
        plan.create_index(
            Index::unique("webhooks_send_slot_unique")
                .on("webhooks_send_slot", ["tenant_id", "endpoint_id", "slot"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("webhooks_send_slot");
        plan.alter_table(Alter::table("webhooks_delivery").drop_column("retry_from"));
        plan.alter_table(Alter::table("webhooks_endpoint").drop_column("retry_after"));
        plan.alter_table(Alter::table("webhooks_endpoint").drop_column("failures"));
    }
}
