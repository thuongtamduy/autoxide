//! Bảng hồ sơ khách, lịch sử mua và nhóm khách của module `customers` (bước 47). Mọi bảng cấp khách
//! hàng: `tenant_id` đứng đầu mọi index (bước 33); hồ sơ và nhóm theo nút có `org_id` (bước 34).
//!
//! Chỉ giữ ID của module khác (người dùng, đơn hàng) — không foreign key xuyên module. Tiền là số
//! nguyên đơn vị nhỏ nhất + mã tiền tệ; thời gian lưu UTC.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

const TABLES: [&str; 5] = [
    "customers_group_members",
    "customers_groups",
    "customers_refund_facts",
    "customers_order_facts",
    "customers_profiles",
];

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_create_customers"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("customers_profiles")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Nút nơi khách đăng ký / mua lần đầu (quyền `unit` / `subtree` của nhân viên).
                .column(schema::uuid("org_id"))
                .column(schema::uuid_null("user_id"))
                // HMAC-SHA256 của số E.164 bằng khoá riêng của khách (`SecretKey::phone_key`).
                .column(schema::string_len_null("phone_key", 64))
                .column(schema::string_len_null("phone", 32))
                .column(schema::string_len_null("email", 320))
                .column(schema::string_len_null("email_lower", 320))
                .column(schema::string_len_null("full_name", 200))
                // Tên chữ thường không dấu (`autoxide_kernel::unstable::search::fold`) để tìm.
                .column(schema::string_len_null("full_name_search", 200))
                .column(schema::date_null("birthday"))
                .column(schema::string_len_null("gender", 16))
                .column(schema::string_len_null("tier_code", 64))
                .column(schema::string_len_null("currency", 3))
                .column(schema::big_integer("total_spent_minor"))
                .column(schema::big_integer("orders_count"))
                .column(schema::timestamp_with_time_zone_null("first_order_at"))
                .column(schema::timestamp_with_time_zone_null("last_order_at"))
                // Trường tự định nghĩa (bước 51 P19), JSON.
                .column(schema::text("custom_fields"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        let profiles = "customers_profiles";
        index(plan, profiles, "customers_profiles_user", &["tenant_id", "user_id"], true);
        index(plan, profiles, "customers_profiles_phone", &["tenant_id", "phone_key"], true);
        index(plan, profiles, "customers_profiles_org", &["tenant_id", "org_id", "id"], false);
        index(plan, profiles, "customers_profiles_name", &["tenant_id", "full_name_search"], false);
        index(plan, profiles, "customers_profiles_email", &["tenant_id", "email_lower"], false);
        plan.create_table(
            Table::new("customers_order_facts")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("order_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("number", 64))
                .column(schema::string_len("channel", 64))
                .column(schema::string_len("status", 32))
                .column(schema::string_len("currency", 3))
                // Tiền người mua thực trả cho hàng hoá (`goods_paid` của `orders`).
                .column(schema::big_integer("net_minor"))
                .column(schema::big_integer("refunded_minor"))
                .column(schema::timestamp_with_time_zone("placed_at"))
                .column(schema::timestamp_with_time_zone_null("completed_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "order_id"]),
        );
        index(
            plan,
            "customers_order_facts",
            "customers_order_facts_profile",
            &["tenant_id", "profile_id", "placed_at"],
            false,
        );
        // Khoản hoàn đã tính (event `orders.refund_completed` nhận lại không trừ hai lần).
        plan.create_table(
            Table::new("customers_refund_facts")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("refund_id"))
                .column(schema::uuid("order_id"))
                .column(schema::big_integer("amount_minor"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "refund_id"]),
        );
        index(
            plan,
            "customers_refund_facts",
            "customers_refund_facts_order",
            &["tenant_id", "order_id"],
            false,
        );
        plan.create_table(
            Table::new("customers_groups")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Nhóm của một nhánh; nút gốc = nhóm của cả khách.
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 100))
                .column(schema::string_len_null("description", 500))
                // `manual` hay `rule`.
                .column(schema::string_len("kind", 16))
                // Quy tắc (JSON) của nhóm `rule`.
                .column(schema::text_null("rule"))
                // Mã nhóm khách cho bảng giá của `catalog`.
                .column(schema::string_len_null("price_group", 64))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "customers_groups", "customers_groups_name", &["tenant_id", "name"], true);
        plan.create_table(
            Table::new("customers_group_members")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("group_id"))
                .column(schema::uuid("profile_id"))
                // `manual` (nhân viên thêm) hay `rule` (quy tắc khớp).
                .column(schema::string_len("source", 16))
                .column(schema::timestamp_with_time_zone("added_at"))
                .primary_key(["tenant_id", "group_id", "profile_id"]),
        );
        index(
            plan,
            "customers_group_members",
            "customers_group_members_profile",
            &["tenant_id", "profile_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
