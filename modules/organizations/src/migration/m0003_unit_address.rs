//! Địa chỉ tuỳ chọn của nút (`address`, JSON của `autoxide_address::api::Address`): mã tỉnh / xã, tên lúc ghi, dòng
//! địa chỉ. Không foreign key sang bảng của module `address` — chỉ giữ mã.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_unit_address"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("organizations_unit").add_column(schema::text_null("address")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("organizations_unit").drop_column("address"));
    }
}
