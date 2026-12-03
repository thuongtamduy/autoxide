//! Hoàn tiền và đổi trả: `orders_refunds` (mọi lượt hoàn của đơn — huỷ, trả hàng, tranh chấp, hoàn
//! tay; chống trùng theo `reference`) và `orders_returns` (yêu cầu trả hàng của người mua). Mọi index
//! có `tenant_id` đứng đầu; tiền là `<tên>_minor` + `currency`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

use super::index;

pub(crate) struct Migration;

const TABLES: [&str; 2] = ["orders_returns", "orders_refunds"];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_returns"
    }

    fn up(&self, plan: &mut Plan) {
        refunds(plan);
        returns(plan);
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}

fn refunds(plan: &mut Plan) {
    plan.create_table(
        Table::new("orders_refunds")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("order_id"))
            .column(schema::uuid_null("return_id"))
            // Khoản thanh toán (`orders_payments`) được hoàn.
            .column(schema::uuid("payment_id"))
            // Mã chống trùng của bên gọi (`orders:<id>:cancel:<khoản>`, `return:<id>`, mã của
            // nhân viên hay của tranh chấp).
            .column(schema::string_len("reference", 200))
            .column(schema::string_len("reference_fingerprint", 64))
            .column(schema::big_integer("amount_minor"))
            .column(schema::string_len("currency", 3))
            // `pending`, `succeeded`, `failed`, `manual` (đã trả ngoài cổng: tiền mặt, chuyển khoản).
            .column(schema::string_len("status", 16))
            // ID lượt hoàn ở `ledger` khi hoàn qua cổng.
            .column(schema::uuid_null("ledger_refund_id"))
            .column(schema::string_len("reason", 200))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    let t = "orders_refunds";
    index(plan, t, "orders_refunds_reference_unique", &["tenant_id", "reference"], true);
    index(plan, t, "orders_refunds_order_idx", &["tenant_id", "order_id"], false);
    index(plan, t, "orders_refunds_ledger_idx", &["tenant_id", "ledger_refund_id"], false);
}

fn returns(plan: &mut Plan) {
    plan.create_table(
        Table::new("orders_returns")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("order_id"))
            // Nút bán của đơn (phạm vi quyền của nhân viên duyệt).
            .column(schema::uuid("org_id"))
            .column(schema::uuid_null("buyer_user_id"))
            .column(schema::string_len("number", 40))
            // `requested`, `approved`, `rejected`, `received`, `refunded`, `closed`.
            .column(schema::string_len("status", 16))
            // Mã của danh sách `orders.return_reason`.
            .column(schema::string_len("reason_code", 64))
            .column(schema::text_null("buyer_note"))
            // `refund`, `exchange`.
            .column(schema::string_len("resolution", 16))
            // `pickup`, `drop_off`, `in_store`.
            .column(schema::string_len("return_method", 16))
            // JSON: danh sách UUID ảnh (tối đa 6).
            .column(schema::text("media_ids"))
            // JSON: `[{line_id, quantity, received, condition}]`.
            .column(schema::text("lines"))
            // Tiền hoàn tính lúc nhận hàng.
            .column(schema::big_integer_null("refund_minor"))
            // JSON: cách tính tiền hoàn (hàng, phí giao, khoản giảm thu lại, giá trị quà trừ).
            .column(schema::text_null("breakdown"))
            .column(schema::string_len("currency", 3))
            // Mã của danh sách `orders.return_rejected` khi từ chối.
            .column(schema::string_len_null("reject_reason", 64))
            .column(schema::uuid_null("warehouse_org_id"))
            .column(schema::timestamp_with_time_zone("requested_at"))
            .column(schema::timestamp_with_time_zone("deadline_at"))
            .column(schema::uuid_null("decided_by"))
            .column(schema::timestamp_with_time_zone_null("decided_at"))
            .column(schema::timestamp_with_time_zone_null("received_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    let t = "orders_returns";
    index(plan, t, "orders_returns_number_unique", &["tenant_id", "number"], true);
    index(plan, t, "orders_returns_org_idx", &["tenant_id", "org_id", "status", "id"], false);
    index(plan, t, "orders_returns_order_idx", &["tenant_id", "order_id"], false);
}
