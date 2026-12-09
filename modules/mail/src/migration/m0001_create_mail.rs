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
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, MODULE, HELPERS);
        for table in ["mail_bounces"] {
            plan.drop_table(table);
        }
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
            .column(schema::string_len("last_code", 20))
            .column(schema::timestamp_with_time_zone("first_at"))
            .column(schema::timestamp_with_time_zone("last_at"))
            .column(schema::timestamp_with_time_zone_null("suppressed_at"))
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
}
