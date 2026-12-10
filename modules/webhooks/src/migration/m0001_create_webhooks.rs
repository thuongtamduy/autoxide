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
        // Giới hạn tần suất gửi thử / gửi lại hàng loạt theo endpoint (`webhooks_throttle`).
        autoxide_kernel::unstable::throttle::create_table(plan, MODULE);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::unstable::throttle::drop_table(plan, MODULE);
        drop_helper_tables(plan, MODULE, HELPERS);
        for table in ["webhooks_attempt", "webhooks_delivery", "webhooks_endpoint"] {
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
            .column(schema::string_null("paused_reason"))
            // Secret cũ khi xoay có thời gian chồng (đã mã hoá như `secret`): còn ký kèm tới `previous_secret_expires_at`.
            .column(schema::text_null("previous_secret"))
            .column(schema::timestamp_with_time_zone_null("previous_secret_expires_at"))
            // Lần gửi hỏng hẳn đầu tiên từ lần thành công gần nhất; hỏng liên tục đủ lâu thì endpoint tự tạm dừng.
            .column(schema::timestamp_with_time_zone_null("failing_since"))
            // Tên các header tuỳ biến (JSON, theo thứ tự tên) — để xem; giá trị nằm ở `headers`.
            .column(schema::text("header_names"))
            // Header tuỳ biến `{tên: giá trị}` đã mã hoá như `secret` (thường mang token của bên nhận); `NULL`: không có.
            .column(schema::text_null("headers")),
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
            // Phần đầu thân phản hồi của lần thử cuối (đã cắt ngắn), để xem bên nhận trả gì.
            .column(schema::text_null("response_body"))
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
    // Lần gửi mới nhất của mỗi endpoint trên một trang danh sách endpoint (`MAX(created_at) … GROUP BY endpoint_id`,
    // rồi dòng đúng thời điểm đó): đọc trong index, không đọc dòng lần gửi (có thân request) nào.
    plan.create_index(
        Index::new("webhooks_delivery_endpoint_created_idx")
            .on("webhooks_delivery", ["tenant_id", "endpoint_id", "created_at"]),
    );
    create_attempts(plan);
}

/// Mỗi lần thử gửi một lần gửi: thời điểm, mã HTTP, thời gian chờ, lỗi rút gọn.
fn create_attempts(plan: &mut Plan) {
    plan.create_table(
        Table::new("webhooks_attempt")
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("delivery_id"))
            // Thứ tự của lần thử trong lần gửi (1, 2, …), như cột `attempts` của lần gửi sau lần thử này.
            .column(schema::integer("attempt"))
            .column(schema::timestamp_with_time_zone("attempted_at"))
            .column(schema::integer_null("response_status"))
            // Từ lúc gửi tới lúc đọc xong câu trả lời, mili giây; `NULL`: không gửi (endpoint tắt, sandbox…).
            .column(schema::integer_null("duration_ms"))
            .column(schema::string_len_null("error", 500))
            .foreign_key(
                ForeignKey::new("webhooks_attempt_delivery_fk")
                    .from("webhooks_attempt", ["delivery_id"])
                    .to("webhooks_delivery", ["id"])
                    .on_delete(ForeignKeyAction::Cascade),
            ),
    );
    // Danh sách lần thử của một lần gửi (lọc + sắp theo id). `delivery_id` đứng đầu: job dọn (quét mọi khách của
    // database) xoá lần gửi thì Postgres tìm lần thử theo khoá ngoại (`ON DELETE CASCADE`, chỉ theo `delivery_id`)
    // bằng chính index này, không quét cả bảng — nên là index quét toàn database (`…_sweep_idx`), không bắt đầu bằng
    // `tenant_id`. Danh sách của một khách vẫn dùng nó (`delivery_id` + `tenant_id` + `id`).
    plan.create_index(
        Index::new("webhooks_attempt_delivery_sweep_idx")
            .on("webhooks_attempt", ["delivery_id", "tenant_id", "id"]),
    );
    // Lịch dọn xoá theo thời điểm thử.
    plan.create_index(
        Index::new("webhooks_attempt_sweep_idx").on("webhooks_attempt", ["attempted_at"]),
    );
}
