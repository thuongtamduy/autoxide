//! Dọn theo hạn lưu (job `notifications.purge`, chạy hằng ngày, một job cho cả database): xoá địa chỉ, tham số, cc /
//! bcc / đính kèm của nhật ký gửi cũ; xoá dòng hộp thư quá hạn và tin đã xong quá [`DONE_RETENTION_DAYS`] ngày. Tin người nhận đã
//! lưu (`saved`) được giữ. Chạy lại vô hại: chỉ so cột thời gian của từng dòng.

use std::sync::Arc;

use autoxide_kernel::db::AllTenants;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::time::{Duration, Timestamp};

use crate::config::NotificationsConfig;
use crate::entity::{Inbox, Message};
use crate::service::{NotificationsService, now};

pub(crate) const PURGE: &str = "notifications.purge";

/// Số ngày giữ tin người nhận đã đánh dấu xong, tính từ lúc đánh dấu.
pub(crate) const DONE_RETENTION_DAYS: i64 = 90;

/// Số dòng job đã đổi.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Purged {
    /// Tin trong nhật ký gửi đã xoá địa chỉ và tham số.
    pub blanked: u64,
    /// Dòng hộp thư quá hạn lưu (theo ngày tạo).
    pub expired: u64,
    /// Tin đã xong quá hạn giữ.
    pub done: u64,
}

impl NotificationsService {
    /// Dọn theo hạn lưu trên cả database (mọi khách); xem [`purge`].
    pub(crate) async fn purge(
        &self,
        sweep: AllTenants<'_>,
        at: Timestamp,
    ) -> Result<Purged, Error> {
        purge(&self.config, sweep, at).await
    }
}

/// Dọn theo hạn lưu trên cả database (mọi khách). `sweep` là handle quét mọi khách
/// (`JobContext::sweep_all_tenants`): việc nền chủ ý không lọc khách, chỉ so cột thời gian của từng dòng. Dùng chung cho
/// module bật (service) và tắt ([`DormantPurgeJob`]).
async fn purge(
    config: &NotificationsConfig,
    sweep: AllTenants<'_>,
    at: Timestamp,
) -> Result<Purged, Error> {
    {
        let transaction = sweep.begin_write().await?;
        let blanked = transaction
            .update::<Message>()
            .set(Message::ADDRESS, None)
            .set(Message::PARAMS, "{}".to_owned())
            .set(Message::LINK, None)
            .set(Message::MAIL_EXTRAS, None)
            .filter(Message::CREATED_AT.lt(at - Duration::from_days(config.retention_days)))
            .filter(Message::ADDRESS.is_not_null())
            .exec()
            .await?;
        // Phần thêm của email (cc, bcc, bản chụp quyền người gọi) cũng xoá ở dòng không có địa chỉ.
        transaction
            .update::<Message>()
            .set(Message::MAIL_EXTRAS, None)
            .filter(Message::CREATED_AT.lt(at - Duration::from_days(config.retention_days)))
            .filter(Message::MAIL_EXTRAS.is_not_null())
            .exec()
            .await?;
        let expired = transaction
            .delete::<Inbox>()
            .filter(Inbox::CREATED_AT.lt(at - Duration::from_days(config.inbox_retention_days)))
            .filter(Inbox::SAVED.eq(false))
            .exec()
            .await?;
        let done = transaction
            .delete::<Inbox>()
            .filter(Inbox::DONE.eq(true))
            .filter(Inbox::DONE_AT.lt(Some(at - Duration::from_days(DONE_RETENTION_DAYS))))
            .filter(Inbox::SAVED.eq(false))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(Purged { blanked, expired, done })
    }
}

/// Job dọn theo hạn khi module đang tắt (chế độ nghỉ; `DormantContext::retention_job`): cùng việc với
/// lúc bật, chỉ cần cấu hình — địa chỉ nhận và hộp thư quá hạn lưu không được giữ chỉ vì module tắt.
pub(crate) struct DormantPurgeJob(pub NotificationsConfig);

#[autoxide_kernel::async_trait]
impl JobHandler for DormantPurgeJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&crate::cross_tenant::PURGE)?;
        let Purged { blanked, expired, done } = purge(&self.0, sweep, now()).await?;
        tracing::info!(blanked, expired, done, "notifications purged (module turned off)");
        Ok(())
    }
}

/// Bộ chạy lịch dọn hằng ngày.
pub(crate) struct PurgeJob(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for PurgeJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&crate::cross_tenant::PURGE)?;
        let Purged { blanked, expired, done } = self.0.purge(sweep, now()).await?;
        tracing::info!(blanked, expired, done, "notifications purged");
        Ok(())
    }
}
