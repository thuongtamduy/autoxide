//! API key "chỉ bản ghi đã chọn" (bước 54 P4): cờ `records_only`; bản ghi của key nằm trong `kernel_shares`
//! (`subject_kind = api_key`). Key có từ trước không rào theo bản ghi.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0052_api_key_records"
    }

    fn up(&self, plan: &mut Plan) {
        let column = schema::boolean("records_only").default(false).to_owned();
        plan.alter_table(Alter::table("auth_api_key").add_column(column));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_api_key").drop_column("records_only"));
    }
}
