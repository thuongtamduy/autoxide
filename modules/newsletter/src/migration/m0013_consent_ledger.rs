//! Đăng ký bản tin trên sổ đồng ý chung của `compliance` (bước 37 C3):
//!
//! - `newsletter_subscriptions.ledger_state` (`''`, `granted`, `withdrawn`): sổ đã biết tới đâu. Dòng có
//!   sẵn nhận `''`, nên lịch `newsletter.backfill_consents` ghi sổ cho mọi đăng ký `confirmed` có sẵn
//!   (idempotent theo `source_ref`) — đây là bước chuyển dữ liệu đồng ý cũ sang sổ chung (migration
//!   không gọi được module khác).
//! - `newsletter_campaigns.format` (`static` mặc định — hành vi cũ, hay `template`): chiến dịch cá
//!   nhân hoá bằng bộ dựng mẫu của kernel.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_consent_ledger"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ thêm được một cột mỗi lệnh `ALTER TABLE`.
        plan.alter_table(
            Alter::table("newsletter_subscriptions")
                .add_column(schema::string_len("ledger_state", 16).default("")),
        );
        // Lịch đồng bộ quét cả database (mọi khách) tìm đăng ký sổ chưa biết.
        plan.create_index(
            Index::new("newsletter_subscriptions_ledger_sweep_idx")
                .on("newsletter_subscriptions", ["ledger_state", "status"]),
        );
        plan.alter_table(
            Alter::table("newsletter_campaigns")
                .add_column(schema::string_len("format", 16).default("static")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("newsletter_campaigns").drop_column("format"));
        plan.drop_index("newsletter_subscriptions_ledger_sweep_idx", "newsletter_subscriptions");
        plan.alter_table(Alter::table("newsletter_subscriptions").drop_column("ledger_state"));
    }
}
