//! Id lượt thu của `ledger` đã trả kỳ: `plans` nhận "kỳ đã trả bằng chính khoản này" theo
//! id lượt thu, không theo mã của đối tác. Cột cho phép null (kỳ trả tay, kỳ trả trước bản này): mở rộng, không phá bản
//! đang chạy.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0017_billing_period_payment"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("plans_billing_period").add_column(schema::uuid_null("payment_id")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("plans_billing_period").drop_column("payment_id"));
    }
}
