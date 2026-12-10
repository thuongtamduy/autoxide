//! The one migration of module `mail`: its tables in their current shape.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const MODULE: &str = "mail";

/// Helper tables the kernel defines and this module owns.
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_mail"
    }

    fn up(&self, plan: &mut Plan) {
        create_tables(plan);
        helper_tables(plan, MODULE, HELPERS);
        // Đếm lượt gửi thử (`POST /mail/test`).
        autoxide_kernel::unstable::throttle::create_table(plan, MODULE);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::unstable::throttle::drop_table(plan, MODULE);
        drop_helper_tables(plan, MODULE, HELPERS);
        plan.drop_table("mail_messages");
        plan.drop_table("mail_bounces");
    }
}

fn create_tables(plan: &mut Plan) {
    plan.create_table(
        Table::new("mail_bounces")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            // Địa chỉ đã chuẩn hoá (chữ thường); độ dài tối đa của một địa chỉ email là 254.
            .column(schema::string_len("address", 320))
            .column(schema::integer("hard_count"))
            // Lần dội cứng tính tới ngưỡng chặn, đặt lại về 0 khi gỡ chặn.
            .column(schema::integer("strikes"))
            // Lần cuối được tính vào ngưỡng: hai lần tính cách nhau ít nhất 24 giờ.
            .column(schema::timestamp_with_time_zone_null("last_strike_at"))
            // Mã SMTP của lần dội cuối; rỗng khi địa chỉ chưa dội lần nào (chỉ bị khiếu nại hay chặn tay).
            .column(schema::string_len("last_code", 20))
            // Lần đầu có dòng, và lần cuối có chuyện (dội, khiếu nại, chặn tay): thời hạn giữ tính từ đây.
            .column(schema::timestamp_with_time_zone("first_at"))
            .column(schema::timestamp_with_time_zone("last_at"))
            .column(schema::timestamp_with_time_zone_null("suppressed_at"))
            // Vì sao đang chặn: `bounces` (đủ ngưỡng dội cứng), `complaint` (người nhận báo spam), `manual`.
            .column(schema::string_len_null("suppressed_reason", 20))
            // Khiếu nại (người nhận báo spam) nhà cung cấp gửi về qua `MailFeedback`.
            .column(schema::integer("complaint_count"))
            .column(schema::timestamp_with_time_zone_null("last_complaint_at"))
            // Thư bị bỏ vì địa chỉ đang chặn: đếm và lần cuối (dấu vết tra được, không im lặng).
            .column(schema::integer("skipped_count"))
            .column(schema::timestamp_with_time_zone_null("last_skipped_at"))
            .column(schema::string_len_null("last_skipped_source", 100))
            .column(schema::timestamp_with_time_zone_null("released_at"))
            .column(schema::uuid_null("released_by"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    // Dọn theo thời hạn giữ.
    plan.create_index(Index::new("mail_bounces_last_at_sweep_idx").on("mail_bounces", ["last_at"]));
    // Một dòng cho mỗi địa chỉ của một khách: hai lần dội cùng lúc không tạo hai dòng.
    plan.create_index(
        Index::unique("mail_bounces_tenant_address_unique")
            .on("mail_bounces", ["tenant_id", "address"]),
    );
    // Danh sách theo khách, phân trang theo ID.
    plan.create_index(
        Index::new("mail_bounces_tenant_id_idx").on("mail_bounces", ["tenant_id", "id"]),
    );
    // Nhật ký từng thư: không có tiêu đề hay thân thư; người nhận che bớt và băm (`messages/mod.rs`).
    plan.create_table(
        Table::new("mail_messages")
            // ID của job gửi thư (UUIDv7): lọc theo thời gian là lọc theo khoảng ID.
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            // `a***@example.com`: độ dài tối đa của một địa chỉ email là 254.
            .column(schema::string_len("recipient", 320))
            // HMAC-SHA256 (hex) của địa chỉ đã chuẩn hoá, khoá riêng của khách.
            .column(schema::string_len("recipient_hash", 64))
            .column(schema::string_len_null("template", 100))
            .column(schema::string_len("status", 20))
            .column(schema::string_len_null("provider_code", 40))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at"))
            .column(schema::timestamp_with_time_zone_null("sent_at")),
    );
    // Danh sách theo khách, phân trang theo ID (kể cả lọc theo thời gian: khoảng ID).
    plan.create_index(
        Index::new("mail_messages_tenant_id_idx").on("mail_messages", ["tenant_id", "id"]),
    );
    // Lọc theo trạng thái (`?status=waiting`).
    plan.create_index(
        Index::new("mail_messages_tenant_status_idx")
            .on("mail_messages", ["tenant_id", "status", "id"]),
    );
    // Lọc theo người nhận (`?email=`), và tìm thư đã gửi gần nhất khi nhà cung cấp báo dội / khiếu nại.
    plan.create_index(
        Index::new("mail_messages_tenant_recipient_idx")
            .on("mail_messages", ["tenant_id", "recipient_hash", "id"]),
    );
    // Dọn theo hạn giữ.
    plan.create_index(
        Index::new("mail_messages_created_at_sweep_idx").on("mail_messages", ["created_at"]),
    );
}
