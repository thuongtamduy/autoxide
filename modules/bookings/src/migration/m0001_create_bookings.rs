//! Bảng của module `bookings` (bước 60). Mọi bảng cấp khách hàng:
//! `tenant_id` đứng đầu mọi index (bước 33); dữ liệu theo nút có `org_id` (bước 34).
//!
//! Chỉ giữ ID của module khác (người dùng, thanh toán của `ledger`) — không foreign key xuyên module.
//! Thời gian lưu UTC; lịch làm việc lặp theo thứ lưu phút trong ngày theo giờ địa phương của nút.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

const TABLES: [&str; 9] = [
    "bookings_guest_challenges",
    "bookings_slots",
    "bookings_sessions",
    "bookings_bookings",
    "bookings_exceptions",
    "bookings_schedules",
    "bookings_service_resources",
    "bookings_resources",
    "bookings_services",
];

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_bookings"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("bookings_services")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 200))
                // Tên theo ngôn ngữ khác, JSON `{"en": "…"}`.
                .column(schema::text("names"))
                .column(schema::string_len("description", 2000))
                .column(schema::integer("duration_minutes"))
                .column(schema::integer("buffer_before_minutes"))
                .column(schema::integer("buffer_after_minutes"))
                .column(schema::big_integer("price_minor"))
                .column(schema::string_len("currency", 3))
                // `none`, `percent`, `amount`.
                .column(schema::string_len("deposit_kind", 16))
                .column(schema::big_integer("deposit_value"))
                .column(schema::integer("capacity"))
                .column(schema::boolean("active"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "bookings_services",
            "bookings_services_org_idx",
            &["tenant_id", "org_id", "id"],
            false,
        );
        index(plan, "bookings_services", "bookings_services_list_idx", &["tenant_id", "id"], false);
        plan.create_table(
            Table::new("bookings_resources")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                // `staff`, `room`, `equipment`.
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("name", 200))
                // Nhân viên: người dùng của bước 34 (chỉ ID).
                .column(schema::uuid_null("user_id"))
                .column(schema::boolean("active"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "bookings_resources",
            "bookings_resources_org_idx",
            &["tenant_id", "org_id", "id"],
            false,
        );
        index(
            plan,
            "bookings_resources",
            "bookings_resources_list_idx",
            &["tenant_id", "id"],
            false,
        );
        index(
            plan,
            "bookings_resources",
            "bookings_resources_user_idx",
            &["tenant_id", "user_id"],
            false,
        );
        plan.create_table(
            Table::new("bookings_service_resources")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("service_id"))
                .column(schema::uuid("resource_id"))
                // `performer` (nhân viên làm được, chọn một) hay `required` (phòng, máy: cần cả).
                .column(schema::string_len("role", 16)),
        );
        index(
            plan,
            "bookings_service_resources",
            "bookings_service_resources_unique",
            &["tenant_id", "service_id", "resource_id"],
            true,
        );
        plan.create_table(
            Table::new("bookings_schedules")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("resource_id"))
                // ISO: 1 = thứ Hai … 7 = Chủ nhật.
                .column(schema::small_integer("weekday"))
                // Phút trong ngày, giờ địa phương của nút: [start, end).
                .column(schema::integer("start_minute"))
                .column(schema::integer("end_minute")),
        );
        index(
            plan,
            "bookings_schedules",
            "bookings_schedules_resource_idx",
            &["tenant_id", "resource_id", "weekday"],
            false,
        );
        plan.create_table(
            Table::new("bookings_exceptions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("resource_id"))
                // `closed` (nghỉ) hay `open` (ca thêm).
                .column(schema::string_len("kind", 16))
                .column(schema::timestamp_with_time_zone("starts_at"))
                .column(schema::timestamp_with_time_zone("ends_at"))
                .column(schema::string_len("reason", 200))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "bookings_exceptions",
            "bookings_exceptions_resource_idx",
            &["tenant_id", "resource_id", "starts_at"],
            false,
        );
        plan.create_table(
            Table::new("bookings_bookings")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("service_id"))
                .column(schema::uuid("resource_id"))
                .column(schema::uuid_null("session_id"))
                .column(schema::integer("seats"))
                .column(schema::timestamp_with_time_zone("starts_at"))
                .column(schema::timestamp_with_time_zone("ends_at"))
                // `held`, `pending`, `confirmed`, `checked_in`, `completed`, `cancelled`,
                // `no_show`, `expired`.
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("customer_user_id"))
                .column(schema::string_len("customer_name", 200))
                .column(schema::string_len_null("customer_phone", 20))
                .column(schema::string_len_null("customer_email", 254))
                .column(schema::string_len("note", 500))
                .column(schema::string_len_null("locale", 35))
                .column(schema::big_integer("price_minor"))
                .column(schema::string_len("currency", 3))
                .column(schema::big_integer("deposit_minor"))
                // `none`, `pending`, `paid`, `refund_pending`, `refunded`, `retained`.
                .column(schema::string_len("deposit_status", 16))
                .column(schema::big_integer("refund_minor"))
                .column(schema::uuid_null("payment_id"))
                .column(schema::timestamp_with_time_zone_null("hold_expires_at"))
                .column(schema::timestamp_with_time_zone_null("reminded_24h_at"))
                .column(schema::timestamp_with_time_zone_null("reminded_2h_at"))
                .column(schema::timestamp_with_time_zone_null("cancelled_at"))
                .column(schema::string_len_null("cancel_reason", 200))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "bookings_bookings",
            "bookings_bookings_org_idx",
            &["tenant_id", "org_id", "id"],
            false,
        );
        index(plan, "bookings_bookings", "bookings_bookings_list_idx", &["tenant_id", "id"], false);
        index(
            plan,
            "bookings_bookings",
            "bookings_bookings_resource_idx",
            &["tenant_id", "resource_id", "starts_at"],
            false,
        );
        index(
            plan,
            "bookings_bookings",
            "bookings_bookings_customer_idx",
            &["tenant_id", "customer_user_id", "id"],
            false,
        );
        // Job giữ tạm hết hạn và nhắc lịch quét cả database theo trạng thái + giờ.
        index(
            plan,
            "bookings_bookings",
            "bookings_bookings_hold_sweep_idx",
            &["status", "hold_expires_at"],
            false,
        );
        index(
            plan,
            "bookings_bookings",
            "bookings_bookings_start_sweep_idx",
            &["status", "starts_at"],
            false,
        );
        plan.create_table(
            Table::new("bookings_sessions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("service_id"))
                .column(schema::uuid("resource_id"))
                .column(schema::timestamp_with_time_zone("starts_at"))
                .column(schema::timestamp_with_time_zone("ends_at"))
                .column(schema::integer("capacity"))
                .column(schema::integer("booked")),
        );
        index(
            plan,
            "bookings_sessions",
            "bookings_sessions_unique",
            &["tenant_id", "service_id", "resource_id", "starts_at"],
            true,
        );
        plan.create_table(
            Table::new("bookings_slots")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("resource_id"))
                .column(schema::timestamp_with_time_zone("slot_start"))
                // Một trong hai: lịch đặt (sức chứa 1) hay buổi (lớp học).
                .column(schema::uuid_null("booking_id"))
                .column(schema::uuid_null("session_id")),
        );
        // Khoá chống chồng giờ: một tài nguyên, một ô 5 phút, một chủ — trên cả hai database.
        index(
            plan,
            "bookings_slots",
            "bookings_slots_unique",
            &["tenant_id", "resource_id", "slot_start"],
            true,
        );
        index(
            plan,
            "bookings_slots",
            "bookings_slots_booking_idx",
            &["tenant_id", "booking_id"],
            false,
        );
        index(
            plan,
            "bookings_slots",
            "bookings_slots_session_idx",
            &["tenant_id", "session_id"],
            false,
        );
        plan.create_table(
            Table::new("bookings_guest_challenges")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("phone", 20))
                .column(schema::string_len("code_hash", 64))
                .column(schema::integer("attempts"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("consumed_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "bookings_guest_challenges",
            "bookings_guest_challenges_sweep_idx",
            &["expires_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
