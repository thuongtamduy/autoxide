//! Cột `unsubscribed_at` của `newsletter_deliveries`: người nhận huỷ đăng ký bằng link của chính
//! thư này (huỷ một chạm hay trang lựa chọn) — để đếm số huỷ của từng chiến dịch (đề bài giao diện
//! B7). Lượt gửi có sẵn: `NULL` (không biết).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_delivery_unsubscribed"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("newsletter_deliveries")
                .add_column(schema::timestamp_with_time_zone_null("unsubscribed_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("newsletter_deliveries").drop_column("unsubscribed_at"));
    }
}
