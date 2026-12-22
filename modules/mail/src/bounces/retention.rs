//! Lịch dọn sổ dội theo thời hạn giữ (`AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS`), lúc module bật cũng như tắt.

use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Cond};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::time::{Duration, Timestamp};

use super::entity::MailBounce as Row;
use super::{Bounces, Reason};

/// Xoá dòng quá thời hạn giữ (`retention_days` ngày) của mọi khách trên database của `sweep`, tính từ lần dội và lần
/// bỏ thư cuối. Dùng chung cho module bật ([`Cleanup`]) và tắt ([`DormantCleanup`]).
pub(super) async fn cleanup(
    retention_days: u32,
    sweep: AllTenants<'_>,
    at: Timestamp,
) -> Result<u64, Error> {
    let cutoff = at - Duration::from_hours(24 * i64::from(retention_days));
    let transaction = sweep.begin_write().await?;
    let deleted = transaction
        .delete::<Row>()
        .filter(Row::LAST_AT.lt(cutoff))
        .filter(
            Cond::any()
                .with(Row::LAST_SKIPPED_AT.is_null())
                .with(Row::LAST_SKIPPED_AT.lt(Some(cutoff))),
        )
        // Lời từ chối nhận thư (khiếu nại spam, chặn tay theo yêu cầu) giữ tới khi được gỡ hay xoá theo yêu cầu của
        // chủ dữ liệu: dọn theo hạn thì thư lại đi tới người đã từ chối. Chặn vì dội cứng vẫn dọn theo hạn.
        .filter(
            Cond::any()
                .with(Row::SUPPRESSED_AT.is_null())
                .with(Row::SUPPRESSED_REASON.eq(Some(Reason::Bounces.as_str().to_owned()))),
        )
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(deleted)
}

/// Loại job dọn hằng ngày.
pub(crate) const CLEANUP: &str = "mail.bounces_cleanup";

/// Thời hạn giữ là một cấu hình cho cả máy chủ và lịch dọn chạy theo database (không có khách): xoá dòng quá hạn của
/// mọi khách trên database đó, lúc module bật cũng như lúc tắt.
pub(crate) const SWEEP_RETENTION: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "mail.bounces_retention",
        "Delete the bounce records (email addresses) of every tenant past the retention period.",
    );

/// Job dọn sổ dội theo thời hạn giữ.
pub(crate) struct Cleanup(pub Arc<Bounces>);

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&SWEEP_RETENTION)?;
        let deleted = self.0.cleanup(sweep, Timestamp::now()).await?;
        tracing::info!(deleted, "mail bounce records past their retention deleted");
        Ok(())
    }
}

/// Job dọn sổ dội khi module đang tắt (chế độ nghỉ; `DormantContext::retention_job`): cùng việc với lúc
/// bật, chỉ cần số ngày giữ — địa chỉ email của người nhận không được giữ quá hạn chỉ vì module tắt.
pub(crate) struct DormantCleanup(pub u32);

#[autoxide_kernel::async_trait]
impl JobHandler for DormantCleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&SWEEP_RETENTION)?;
        let deleted = cleanup(self.0, sweep, Timestamp::now()).await?;
        tracing::info!(
            deleted,
            "mail bounce records past their retention deleted (module turned off)"
        );
        Ok(())
    }
}
