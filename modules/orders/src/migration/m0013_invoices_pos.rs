//! Hoá đơn điện tử của đơn (`orders_invoice_links`) và bán tại quầy (`orders_pos_shifts`,
//! `orders_pos_sales`). Mọi index có `tenant_id` đứng đầu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::index;

pub(crate) struct Migration;

const TABLES: [&str; 3] = ["orders_pos_sales", "orders_pos_shifts", "orders_invoice_links"];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_invoices_pos"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("orders_invoice_links")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("order_id"))
                // Lần trả hàng của hoá đơn điều chỉnh.
                .column(schema::uuid_null("return_id"))
                // `sales`, `cash_register`, `adjustment`.
                .column(schema::string_len("kind", 16))
                // Chứng từ của `invoices` (chỉ giữ ID).
                .column(schema::uuid("document_id"))
                .column(schema::string_len("status", 16))
                // Mã tham chiếu gửi `invoices` (`orders:<id>:invoice`…).
                .column(schema::string_len("reference", 200))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        let t = "orders_invoice_links";
        index(plan, t, "orders_invoice_links_reference_key", &["tenant_id", "reference"], true);
        index(plan, t, "orders_invoice_links_order_idx", &["tenant_id", "order_id"], false);
        plan.create_table(
            Table::new("orders_pos_shifts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Cửa hàng.
                .column(schema::uuid("org_id"))
                .column(schema::string_len("register_code", 40))
                // `<org>:<quầy>` khi ca đang mở, NULL khi đã đóng: unique — một ca mở mỗi quầy.
                .column(schema::string_len_null("open_key", 100))
                .column(schema::uuid("opened_by"))
                .column(schema::timestamp_with_time_zone("opened_at"))
                .column(schema::string_len("currency", 3))
                .column(schema::big_integer("opening_cash_minor"))
                .column(schema::uuid_null("closed_by"))
                .column(schema::timestamp_with_time_zone_null("closed_at"))
                .column(schema::big_integer_null("expected_cash_minor"))
                .column(schema::big_integer_null("counted_cash_minor"))
                .column(schema::big_integer_null("variance_minor"))
                .column(schema::string_len_null("variance_reason", 64))
                .column(schema::string_len_null("variance_note", 1000))
                .column(schema::uuid_null("approved_by"))
                .column(schema::timestamp_with_time_zone_null("approved_at"))
                // `open`, `pending_approval`, `closed`.
                .column(schema::string_len("status", 20))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        let t = "orders_pos_shifts";
        index(plan, t, "orders_pos_shifts_open_key", &["tenant_id", "open_key"], true);
        index(plan, t, "orders_pos_shifts_org_idx", &["tenant_id", "org_id", "opened_at"], false);
        plan.create_table(
            Table::new("orders_pos_sales")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("shift_id"))
                // Mã của máy quầy (chống trùng khi máy gửi lại, kể cả lúc ngoại tuyến).
                .column(schema::string_len("reference", 200))
                .column(schema::string_len("fingerprint", 64))
                .column(schema::uuid("order_id"))
                // Tiền mặt thực vào két (đã trừ tiền thối) — để tính tiền két dự kiến.
                .column(schema::big_integer("cash_minor"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "shift_id", "reference"]),
        );
        index(
            plan,
            "orders_pos_sales",
            "orders_pos_sales_order_idx",
            &["tenant_id", "order_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
