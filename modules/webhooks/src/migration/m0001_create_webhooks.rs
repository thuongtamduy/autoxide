//! The one migration of module `webhooks`: its tables in their current shape.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "webhooks";

/// Helper tables the kernel defines and this module owns.
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_webhooks"
    }

    fn up(&self, plan: &mut Plan) {
        create_tables(plan);
        helper_tables(plan, MODULE, HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, HELPERS);
        for table in ["webhooks_delivery", "webhooks_endpoint"] {
            plan.drop_table(table);
        }
    }
}

fn create_tables(plan: &mut Plan) {
    plan.create_table(
        Table::new("webhooks_endpoint")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("url", 2048))
            .column(schema::string_len("description", 200))
            // Cần bản gốc để ký mỗi lần gửi, nên không lưu dạng băm được.
            // Secret ký đã mã hoá (`sealed:v1:…`): dài hơn secret gốc.
            .column(schema::text("secret"))
            // Danh sách tên event, dạng JSON (`["*"]`: mọi event).
            .column(schema::text("events"))
            .column(schema::timestamp_with_time_zone_null("disabled_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            // Mỗi cột một câu `ALTER`: SQLite chỉ thêm được một cột mỗi câu.
            .column(schema::uuid_null("org_id"))
            .column(schema::uuid_null("owner_id"))
            .column(schema::uuid_null("owner_credential"))
            .column(schema::text_null("owner_limit"))
            .column(schema::string_null("paused_reason")),
    );
    // Unique: hai dòng không thể cùng một vị trí trong chuỗi.
    plan.create_index(
        Index::new("webhooks_endpoint_org_idx")
            .on("webhooks_endpoint", ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("webhooks_endpoint_tenant_list_idx")
            .on("webhooks_endpoint", ["tenant_id", "id"]),
    );
    plan.create_table(
        Table::new("webhooks_delivery")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("endpoint_id"))
            .column(schema::uuid("event_id"))
            .column(schema::string_len("event_name", 200))
            // Thân request đã dựng sẵn: mỗi lần thử gửi đúng cùng một nội dung.
            .column(schema::text("body"))
            // `pending`, `succeeded` hoặc `failed`.
            .column(schema::string_len("status", 16))
            .column(schema::integer("attempts"))
            .column(schema::integer_null("response_status"))
            .column(schema::text_null("last_error"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone_null("last_attempt_at"))
            .column(schema::timestamp_with_time_zone_null("delivered_at"))
            .foreign_key(
                ForeignKey::new("webhooks_delivery_endpoint_fk")
                    .from("webhooks_delivery", ["endpoint_id"])
                    .to("webhooks_endpoint", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    plan.create_index(
        Index::new("webhooks_delivery_created_sweep_idx").on("webhooks_delivery", ["created_at"]),
    );
    // Một event chỉ được gửi tới một nơi nhận một lần, kể cả khi event được giao lại.
    // Index này cũng phục vụ danh sách lần gửi của một nơi nhận.
    plan.create_index(
        Index::unique("webhooks_delivery_endpoint_event_unique")
            .on("webhooks_delivery", ["tenant_id", "endpoint_id", "event_id"]),
    );
    plan.create_index(
        Index::new("webhooks_delivery_endpoint_idx")
            .on("webhooks_delivery", ["tenant_id", "endpoint_id", "id"]),
    );
}
