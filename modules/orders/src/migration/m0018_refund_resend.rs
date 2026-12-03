//! Lượt hoàn gửi lại được an toàn: cột `send_lease_until` (đang có lời gọi / job gửi lượt hoàn tới `ledger` tới mốc
//! này — không ai gửi chen) và index cho job `orders.resend_refunds` (quét lượt hoàn `pending` theo đã / chưa có mã
//! `ledger` rồi `updated_at`, mọi
//! khách, như `ledger_refunds_status_sweep_idx` của `ledger`). Chỉ thêm cột nullable và index: không phá bản đang chạy.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLE: &str = "orders_refunds";
const NAME: &str = "orders_refunds_status_sweep_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0018_refund_resend"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table(TABLE)
                .add_column(schema::timestamp_with_time_zone_null("send_lease_until")),
        );
        super::index(plan, TABLE, NAME, &["status", "ledger_refund_id", "updated_at"], false);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(NAME, TABLE);
        plan.alter_table(Alter::table(TABLE).drop_column("send_lease_until"));
    }
}
