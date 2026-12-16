//! Báo chủ thể từng người SAU khi đã báo công khai (Nghị định 356/2025/NĐ-CP Điều 29 khoản 3: không báo kịp từng người
//! thì báo công khai, rồi gửi từng người ngay khi điều kiện kỹ thuật cho phép): lúc đã gửi từng người ghi riêng, lần báo
//! đầu (đúng hạn) giữ nguyên. Dòng đã báo từng người lấy luôn mốc đó.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_breach_individual_notice"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("privacy_breach").add_column(
            schema::timestamp_with_time_zone_null("subjects_individually_notified_at"),
        ));
        plan.data(FillIndividualNotices);
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_breach").drop_column("subjects_individually_notified_at"),
        );
    }
}

/// Sự cố đã báo chủ thể từng người: mốc báo từng người là mốc đã ghi. Sổ sự cố nhỏ (vài dòng mỗi khách): một câu.
struct FillIndividualNotices;

#[autoxide_kernel::async_trait]
impl DataStep for FillIndividualNotices {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        db.sql(
            "UPDATE privacy_breach SET subjects_individually_notified_at = subjects_notified_at \
             WHERE subjects_notice_method = 'individual'",
        )
        .execute()
        .await?;
        Ok(())
    }
}
