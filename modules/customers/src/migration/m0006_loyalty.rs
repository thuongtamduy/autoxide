//! Bảng điểm thưởng, hạng thành viên và voucher tặng của `customers` (bước 47 mục 3, 6). Quy tắc và
//! hạng là dữ liệu có ngày hiệu lực, chỉ thêm; sổ điểm chỉ thêm; số dư đổi bằng `rows::adjust`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan, Table};

pub(crate) struct Migration;

const TABLES: [&str; 7] = [
    "customers_voucher_programs",
    "customers_point_holds",
    "customers_points_entries",
    "customers_points_lots",
    "customers_points_balances",
    "customers_tiers",
    "customers_loyalty_rules",
];

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_loyalty"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("customers_loyalty_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Mỗi `earn_per_minor` tiền hàng đã trả được `points_per_unit` điểm.
                .column(schema::big_integer("earn_per_minor"))
                .column(schema::big_integer("points_per_unit"))
                // Giá trị một điểm (đơn vị nhỏ nhất của `currency`).
                .column(schema::big_integer("point_value_minor"))
                .column(schema::string_len("currency", 3))
                .column(schema::integer("points_valid_months"))
                .column(schema::big_integer("min_redeem_points"))
                // Trần đổi điểm theo phần vạn giá trị đơn (5000 = 50%).
                .column(schema::integer("max_redeem_ratio_bp"))
                .column(schema::timestamp_with_time_zone("effective_from"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "customers_loyalty_rules",
            "customers_loyalty_rules_from",
            &["tenant_id", "effective_from"],
            false,
        );
        plan.create_table(
            Table::new("customers_tiers")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("code", 64))
                .column(schema::string_len("name", 100))
                // Chi tiêu 12 tháng trượt tối thiểu để vào hạng.
                .column(schema::big_integer("threshold_minor"))
                .column(schema::string_len("currency", 3))
                // Hệ số tích điểm, phần vạn (12000 = ×1,2).
                .column(schema::integer("earn_multiplier_bp"))
                .column(schema::integer("rank"))
                .column(schema::timestamp_with_time_zone("effective_from"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "customers_tiers",
            "customers_tiers_code",
            &["tenant_id", "code", "effective_from"],
            true,
        );
        plan.create_table(
            Table::new("customers_points_balances")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                // Điểm dùng được (đã trừ phần đang giữ).
                .column(schema::big_integer("balance"))
                .column(schema::big_integer("held"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "profile_id"]),
        );
        plan.create_table(
            Table::new("customers_points_lots")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::big_integer("earned"))
                // Còn lại (gồm phần đang giữ) và phần đang giữ cho đơn chưa xác nhận.
                .column(schema::big_integer("remaining"))
                .column(schema::big_integer("held"))
                // Giá trị một điểm lúc tích: nghĩa vụ ghi theo giá trị này.
                .column(schema::big_integer("value_minor_per_point"))
                .column(schema::string_len("currency", 3))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::string_len("source_ref", 200))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        let lots = "customers_points_lots";
        index(plan, lots, "customers_points_lots_source", &["tenant_id", "source_ref"], true);
        index(
            plan,
            lots,
            "customers_points_lots_profile",
            &["tenant_id", "profile_id", "expires_at", "id"],
            false,
        );
        index(plan, lots, "customers_points_lots_expiry", &["tenant_id", "expires_at"], false);
        plan.create_table(
            Table::new("customers_points_entries")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::uuid_null("lot_id"))
                // `lot_id` hay `''`: khoá chống ghi hai lần không vướng NULL.
                .column(schema::string_len("lot_key", 36))
                // `earn/hold/redeem/release/expire/adjust/restore`.
                .column(schema::string_len("kind", 16))
                .column(schema::big_integer("points"))
                .column(schema::big_integer("value_minor"))
                .column(schema::string_len("currency", 3))
                .column(schema::string_len("reference", 200))
                .column(schema::string_len_null("reason", 500))
                .column(schema::uuid_null("actor_id"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        let entries = "customers_points_entries";
        index(
            plan,
            entries,
            "customers_points_entries_ref",
            &["tenant_id", "reference", "kind", "lot_key"],
            true,
        );
        index(
            plan,
            entries,
            "customers_points_entries_profile",
            &["tenant_id", "profile_id", "id"],
            false,
        );
        plan.create_table(
            Table::new("customers_point_holds")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("reference", 200))
                .column(schema::uuid("profile_id"))
                .column(schema::big_integer("points"))
                // Tiền người mua được trừ (điểm × giá trị điểm hiện hành).
                .column(schema::big_integer("amount_minor"))
                .column(schema::string_len("currency", 3))
                // `[{lot_id, points}]`.
                .column(schema::text("lots"))
                // `held/confirmed/released`.
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "reference"]),
        );
        index(
            plan,
            "customers_point_holds",
            "customers_point_holds_status",
            &["tenant_id", "status", "expires_at"],
            false,
        );
        plan.create_table(
            Table::new("customers_voucher_programs")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // `birthday`, `purchase` hay `points`.
                .column(schema::string_len("kind", 16))
                // Chương trình voucher của `promotions`.
                .column(schema::uuid("promotion_id"))
                // Đổi điểm: số điểm phải trả.
                .column(schema::big_integer_null("points_cost"))
                // Sau khi mua: tiền hàng tối thiểu của đơn.
                .column(schema::big_integer_null("min_order_minor"))
                .column(schema::boolean("active"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "customers_voucher_programs",
            "customers_voucher_programs_kind",
            &["tenant_id", "kind", "active"],
            false,
        );
        // Ngày sinh dạng `MM-DD` để job voucher sinh nhật tìm theo index trên cả hai database (tách
        // tháng / ngày của cột `date` mỗi database viết một kiểu).
        plan.alter_table(
            Alter::table("customers_profiles")
                .add_column(schema::string_len_null("birthday_md", 5)),
        );
        index(
            plan,
            "customers_profiles",
            "customers_profiles_birthday",
            &["tenant_id", "birthday_md"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("customers_profiles_birthday", "customers_profiles");
        plan.alter_table(Alter::table("customers_profiles").drop_column("birthday_md"));
        for table in TABLES {
            plan.drop_table(table);
        }
    }
}
