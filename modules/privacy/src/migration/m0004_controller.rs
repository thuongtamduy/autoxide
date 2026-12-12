//! Hồ sơ pháp nhân của khách cho mục đích bảo vệ dữ liệu cá nhân (`privacy_controller`): một dòng cho mỗi khách, nguồn
//! điền sẵn dòng "bên kiểm soát" của hồ sơ theo luật.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "privacy_controller";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_controller"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::uuid("tenant_id"))
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("tax_code", 50))
                .column(schema::string_len("address", 500))
                .column(schema::string_len("representative", 200))
                .column(schema::string_len("contact", 500))
                .column(schema::string_len("protection_unit", 500))
                .column(schema::string_len("protection_contact", 500))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Mỗi khách đúng một hồ sơ: hai lần ghi đầu tiên cùng lúc thì một bên thua (đọc lại rồi sửa).
        plan.create_index(
            Index::unique("privacy_controller_tenant_unique").on(TABLE, ["tenant_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}
