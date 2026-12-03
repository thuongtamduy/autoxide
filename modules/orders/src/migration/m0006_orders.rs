//! Đặt hàng và đơn: lượt đặt (`orders_checkouts`, chống trùng theo `Idempotency-Key`), đơn, dòng
//! đơn, thuế của dòng, lịch sử trạng thái, khoản thanh toán, hoãn hoàn tất. Mọi index có `tenant_id`
//! đứng đầu. Tiền: cột `<tên>_minor` (BIGINT) cùng một cột `currency` của đơn — một đơn
//! chỉ có một loại tiền.

use autoxide_kernel::migration::Plan;
use autoxide_kernel::migration::prelude::*;

use super::index;

pub(crate) struct Migration;

const TABLES: [&str; 7] = [
    "orders_completion_holds",
    "orders_payments",
    "orders_status_history",
    "orders_line_taxes",
    "orders_lines",
    "orders_orders",
    "orders_checkouts",
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_orders"
    }

    fn up(&self, plan: &mut Plan) {
        checkouts(plan);
        orders(plan);
        lines(plan);
        history_and_payments(plan);
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}

fn checkouts(plan: &mut Plan) {
    plan.create_table(
        autoxide_kernel::migration::Table::new("orders_checkouts")
            // = ID của đơn sẽ tạo (một người bán) — mã tham chiếu giữ chỗ `orders:<id>`.
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            // `user:<id>` hay `cart:<id>` (vãng lai).
            .column(schema::string_len("owner_key", 80))
            // `Idempotency-Key` của người mua.
            .column(schema::string_len("reference", 200))
            .column(schema::string_len("fingerprint", 64))
            .column(schema::uuid("cart_id"))
            // `reserving`, `placed`, `failed`.
            .column(schema::string_len("state", 16))
            .column(schema::string_len_null("failure_code", 100))
            // JSON: chỗ đã giữ (`inventory`, `promotions`).
            .column(schema::text("holds"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    let t = "orders_checkouts";
    index(
        plan,
        t,
        "orders_checkouts_reference_unique",
        &["tenant_id", "owner_key", "reference"],
        true,
    );
    index(plan, t, "orders_checkouts_state_idx", &["tenant_id", "state", "created_at"], false);
}

fn orders(plan: &mut Plan) {
    let mut table = autoxide_kernel::migration::Table::new("orders_orders")
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
        // Nút bán (cửa hàng / người bán).
        .column(schema::uuid("org_id"))
        .column(schema::uuid_null("checkout_id"))
        .column(schema::string_len("number", 40))
        // `web`, `pos` hay mã kênh ngoài.
        .column(schema::string_len("channel", 32))
        .column(schema::string_len_null("external_ref", 100))
        .column(schema::uuid_null("buyer_user_id"))
        // HMAC theo khách của số điện thoại chuẩn hoá (chống bom hàng, gắn đơn vãng lai).
        .column(schema::string_len_null("buyer_key", 64))
        // JSON: tên, số điện thoại, email; người nhận hộ.
        .column(schema::text("contact"))
        // JSON: địa chỉ giao (bản chụp).
        .column(schema::text_null("ship_to"))
        // JSON: cách giao đã chọn (bản chụp: phương thức, `option_key`, hãng, phí, ngày dự kiến).
        .column(schema::text_null("shipping_option"))
        .column(schema::uuid_null("pickup_org_id"))
        .column(schema::string_len("status", 32))
        .column(schema::string_len("payment_status", 32))
        .column(schema::string_len("fulfillment_status", 32))
        .column(schema::string_len("payment_method", 32))
        .column(schema::string_len("funds_flow", 32))
        .column(schema::string_len("currency", 3));
    for money in [
        "subtotal",
        "discount",
        "shipping_fee",
        "shipping_discount",
        "tax",
        "total",
        "paid",
        "refunded",
    ] {
        table = table.column(schema::big_integer(format!("{money}_minor")));
    }
    table = table
        // = `expires_at` của thanh toán ở `ledger`.
        .column(schema::timestamp_with_time_zone_null("payment_due_at"))
        .column(schema::text_null("attribution"))
        // JSON: kết quả khuyến mại lúc đặt (ảnh chụp cho đổi trả, hoá đơn).
        .column(schema::text_null("promotions"))
        .column(schema::boolean("stock_shortage"))
        .column(schema::text_null("invoice_request"))
        .column(schema::string_len_null("terms_version", 40))
        .column(schema::string_len_null("note", 1000))
        .column(schema::string_len("locale", 16))
        .column(schema::timestamp_with_time_zone("placed_at"))
        .column(schema::timestamp_with_time_zone_null("confirmed_at"))
        .column(schema::timestamp_with_time_zone_null("delivered_at"))
        .column(schema::timestamp_with_time_zone_null("completed_at"))
        .column(schema::timestamp_with_time_zone_null("cancelled_at"))
        .column(schema::string_len_null("cancel_reason", 200))
        // Tăng mỗi lần đổi (ETag / `If-Match`).
        .column(schema::integer("version"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(table);
    let t = "orders_orders";
    index(plan, t, "orders_orders_number_unique", &["tenant_id", "number"], true);
    index(
        plan,
        t,
        "orders_orders_external_unique",
        &["tenant_id", "channel", "external_ref"],
        true,
    );
    index(plan, t, "orders_orders_org_idx", &["tenant_id", "org_id", "placed_at", "id"], false);
    index(plan, t, "orders_orders_buyer_idx", &["tenant_id", "buyer_user_id", "id"], false);
    index(plan, t, "orders_orders_due_idx", &["tenant_id", "status", "payment_due_at"], false);
    index(plan, t, "orders_orders_delivered_idx", &["tenant_id", "status", "delivered_at"], false);
    index(plan, t, "orders_orders_buyer_key_idx", &["tenant_id", "buyer_key"], false);
}

fn lines(plan: &mut Plan) {
    let mut table = autoxide_kernel::migration::Table::new("orders_lines")
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("order_id"))
        // Khoá dòng gửi cho `inventory` / `promotions` (ID biến thể, hay `gift:<…>`).
        .column(schema::string_len("line_key", 120))
        .column(schema::uuid_null("parent_line_id"))
        .column(schema::uuid("variant_id"))
        .column(schema::uuid("product_id"))
        .column(schema::uuid_null("category_id"))
        .column(schema::uuid("seller_org_id"))
        // `physical`, `digital`, `service`, `bundle`.
        .column(schema::string_len("kind", 16))
        .column(schema::string_len("sku", 100))
        .column(schema::string_len("name", 300))
        // JSON: bản chụp biến thể (nhãn tuỳ chọn, ảnh, bảo hành, cân nặng…).
        .column(schema::text("snapshot"))
        .column(schema::string_len("sale_mode", 16))
        .column(schema::date_null("preorder_available_on"))
        .column(schema::boolean("requires_shipping"))
        .column(schema::boolean("tax_inclusive"))
        .column(schema::big_integer("quantity"));
    for money in ["unit_price", "subtotal", "discount", "net", "tax", "total"] {
        table = table.column(schema::big_integer(format!("{money}_minor")));
    }
    table = table
        .column(schema::big_integer_null("compare_at_minor"))
        // JSON: khoản giảm kèm lý do, ai trả (`funding`) và nguồn.
        .column(schema::text("discounts"))
        .column(schema::uuid_null("gift_of"))
        .column(schema::uuid_null("warehouse_org_id"))
        .column(schema::big_integer("returned_quantity"))
        .column(schema::timestamp_with_time_zone("created_at"));
    plan.create_table(table);
    let t = "orders_lines";
    index(plan, t, "orders_lines_order_idx", &["tenant_id", "order_id"], false);
    index(plan, t, "orders_lines_variant_idx", &["tenant_id", "variant_id", "order_id"], false);
    index(plan, t, "orders_lines_product_idx", &["tenant_id", "product_id"], false);
    plan.create_table(
        autoxide_kernel::migration::Table::new("orders_line_taxes")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("line_id"))
            // Mã loại thuế của engine thuế (vd `vat`).
            .column(schema::string_len("tax_code", 40))
            // Chuỗi thập phân như `TaxEngine` trả (vd `"8"`).
            .column(schema::string_len("rate", 20))
            .column(schema::boolean("exempt"))
            .column(schema::big_integer("base_minor"))
            .column(schema::big_integer("amount_minor"))
            .primary_key(["tenant_id", "line_id", "tax_code"]),
    );
}

fn history_and_payments(plan: &mut Plan) {
    plan.create_table(
        autoxide_kernel::migration::Table::new("orders_status_history")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("order_id"))
            .column(schema::string_len_null("from_status", 32))
            .column(schema::string_len("to_status", 32))
            // `buyer`, `staff`, `system`, `payment`, `shipping`, `channel`.
            .column(schema::string_len("cause", 16))
            .column(schema::uuid_null("actor_id"))
            .column(schema::string_len_null("reason", 200))
            .column(schema::timestamp_with_time_zone("at")),
    );
    index(
        plan,
        "orders_status_history",
        "orders_status_history_order_idx",
        &["tenant_id", "order_id", "id"],
        false,
    );
    plan.create_table(
        autoxide_kernel::migration::Table::new("orders_payments")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("order_id"))
            // `order`, `advance`, `balance`.
            .column(schema::string_len("purpose", 16))
            // `card`, `wallet`, `vietqr`, `bank_transfer`, `cod`, `cash`, `card_terminal`…
            .column(schema::string_len("method", 32))
            .column(schema::string_len_null("gateway", 64))
            // ID thanh toán ở `ledger`.
            .column(schema::uuid_null("ledger_payment_id"))
            .column(schema::string_len_null("external_id", 200))
            // Mã gửi đối tác / `ledger`: `orders:<order_id>:<purpose>:<lần>`.
            .column(schema::string_len("reference", 200))
            .column(schema::big_integer("amount_minor"))
            .column(schema::string_len("currency", 3))
            .column(schema::big_integer_null("tendered_minor"))
            // `pending`, `succeeded`, `failed`, `expired`, `refunded_partial`, `refunded`.
            .column(schema::string_len("status", 24))
            // JSON: việc người mua phải làm (`redirect_url`, `qr_payload`, `transfer_code`).
            .column(schema::text_null("action"))
            .column(schema::timestamp_with_time_zone_null("expires_at"))
            .column(schema::timestamp_with_time_zone_null("succeeded_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    let t = "orders_payments";
    index(plan, t, "orders_payments_reference_unique", &["tenant_id", "reference"], true);
    index(plan, t, "orders_payments_order_idx", &["tenant_id", "order_id"], false);
    index(plan, t, "orders_payments_ledger_idx", &["tenant_id", "ledger_payment_id"], false);
    plan.create_table(
        autoxide_kernel::migration::Table::new("orders_completion_holds")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("order_id"))
            .column(schema::string_len("reference", 200))
            .column(schema::timestamp_with_time_zone("created_at"))
            .primary_key(["tenant_id", "order_id", "reference"]),
    );
}
