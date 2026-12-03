//! Ô người mua nhập lúc đặt hàng (`orders_orders.custom_fields`), thông tin trả góp của khoản
//! thu (`orders_payments.installment`), số serial ghi khi chuẩn bị hàng (`orders_line_serials`), bảo
//! hành (`orders_warranties`) và phiếu bảo hành (`orders_warranty_claims`). Mọi index có `tenant_id`
//! đứng đầu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan, Table};

use super::index;

pub(crate) struct Migration;

const TABLES: [&str; 3] = ["orders_warranty_claims", "orders_warranties", "orders_line_serials"];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0015_warranty_fields"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
        plan.alter_table(
            Alter::table("orders_orders").add_column(schema::text_null("custom_fields")),
        );
        plan.alter_table(
            Alter::table("orders_payments").add_column(schema::text_null("installment")),
        );
        plan.create_table(
            Table::new("orders_line_serials")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("order_id"))
                .column(schema::uuid("line_id"))
                .column(schema::string_len("serial", 100))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "line_id", "serial"]),
        );
        index(
            plan,
            "orders_line_serials",
            "orders_line_serials_order_idx",
            &["tenant_id", "order_id"],
            false,
        );
        plan.create_table(
            Table::new("orders_warranties")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("order_id"))
                .column(schema::uuid("order_line_id"))
                .column(schema::uuid("product_id"))
                .column(schema::uuid("variant_id"))
                .column(schema::string_len_null("serial", 100))
                // Serial, hay `-` khi bảo hành theo dòng đơn (unique không dùng NULL).
                .column(schema::string_len("serial_key", 100))
                .column(schema::uuid_null("buyer_user_id"))
                .column(schema::string_len_null("buyer_key", 64))
                .column(schema::timestamp_with_time_zone("starts_at"))
                .column(schema::timestamp_with_time_zone("ends_at"))
                // `active`, `expired`, `void`.
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        let t = "orders_warranties";
        index(
            plan,
            t,
            "orders_warranties_line_key",
            &["tenant_id", "order_line_id", "serial_key"],
            true,
        );
        index(plan, t, "orders_warranties_serial_idx", &["tenant_id", "serial"], false);
        index(plan, t, "orders_warranties_buyer_idx", &["tenant_id", "buyer_user_id"], false);
        index(plan, t, "orders_warranties_key_idx", &["tenant_id", "buyer_key"], false);
        index(plan, t, "orders_warranties_due_idx", &["tenant_id", "status", "ends_at"], false);
        plan.create_table(
            Table::new("orders_warranty_claims")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("warranty_id"))
                // Nơi nhận (cửa hàng, trung tâm bảo hành).
                .column(schema::uuid("org_id"))
                .column(schema::string_len("number", 40))
                // `received`, `inspecting`, `repairing`, `replacing`, `ready`, `returned`, `rejected`.
                .column(schema::string_len("status", 16))
                .column(schema::text("issue"))
                .column(schema::text_null("resolution"))
                .column(schema::timestamp_with_time_zone("due_at"))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        let t = "orders_warranty_claims";
        index(plan, t, "orders_warranty_claims_number_key", &["tenant_id", "number"], true);
        index(
            plan,
            t,
            "orders_warranty_claims_org_idx",
            &["tenant_id", "org_id", "status", "id"],
            false,
        );
        index(plan, t, "orders_warranty_claims_warranty_idx", &["tenant_id", "warranty_id"], false);
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
        plan.alter_table(Alter::table("orders_payments").drop_column("installment"));
        plan.alter_table(Alter::table("orders_orders").drop_column("custom_fields"));
    }
}
