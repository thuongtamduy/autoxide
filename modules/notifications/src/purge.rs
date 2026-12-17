//! Dọn theo hạn lưu (job `notifications.purge`, chạy hằng ngày, một job cho cả database): xoá địa chỉ, tham số, cc /
//! bcc / đính kèm và khoá người nhận của địa chỉ thô trong nhật ký gửi cũ; xoá dòng hộp thư quá hạn và tin đã xong quá [`DONE_RETENTION_DAYS`] ngày. Tin người nhận đã
//! lưu (`saved`) được giữ. Chạy lại vô hại: chỉ so cột thời gian của từng dòng.

use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::time::{Duration, Timestamp};

use crate::config::NotificationsConfig;
use crate::entity::{Inbox, Message};
use crate::service::{NotificationsService, now};

pub(crate) const PURGE: &str = "notifications.purge";

/// Số ngày giữ tin người nhận đã đánh dấu xong, tính từ lúc đánh dấu.
pub(crate) const DONE_RETENTION_DAYS: i64 = 90;

/// Số dòng mỗi lô (một transaction) khi thay khoá người nhận của địa chỉ thô quá hạn; test dùng lô nhỏ để đi qua nhiều lô.
const PURGE_BATCH: u64 = if cfg!(test) { 2 } else { 500 };

/// Số dòng job đã đổi.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Purged {
    /// Tin trong nhật ký gửi đã xoá địa chỉ và tham số.
    pub blanked: u64,
    /// Dòng hộp thư quá hạn lưu (theo ngày tạo).
    pub expired: u64,
    /// Tin đã xong quá hạn giữ.
    pub done: u64,
    /// Tin gửi tới địa chỉ thô đã thay khoá người nhận (bản băm) bằng `purged:<id>`.
    pub rekeyed: u64,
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

/// Số ngày giữ địa chỉ (và tham số) của tin `privacy` gửi tới địa chỉ thô của người không tài khoản (xem [`purge`]).
const PRIVATE_ADDRESS_DAYS: i64 = 2;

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
            // Đủ cho `mail_extras`: cột chỉ có ở tin email không bị bỏ qua, mà tin đó luôn có địa chỉ; nơi xoá địa chỉ
            // khác (xoá tài khoản) xoá cả cột trong cùng câu lệnh.
            .set(Message::MAIL_EXTRAS, None)
            .filter(Message::CREATED_AT.lt(at - Duration::from_days(config.retention_days)))
            .filter(Message::ADDRESS.is_not_null())
            .exec()
            .await?;
        // Địa chỉ người không tài khoản / người giám hộ trong tin `privacy` (kết quả yêu cầu, link yêu cầu, xác nhận địa
        // chỉ): `privacy` chỉ giữ địa chỉ đó một ngày sau khi xong việc, nên bản trong nhật ký gửi cũng không nằm lâu hơn
        // [`PRIVATE_ADDRESS_DAYS`] ngày (tin đã xong); tham số (token) đi cùng.
        let outcome_kinds: Vec<String> = crate::registry::PRIVATE_ADDRESS_KINDS
            .iter()
            .map(|kind| kind.key().to_owned())
            .collect();
        let finished: Vec<String> =
            ["sent", "failed", "skipped", "canceled"].map(str::to_owned).into();
        transaction
            .update::<Message>()
            .set(Message::ADDRESS, None)
            .set(Message::PARAMS, "{}".to_owned())
            .filter(Message::KIND.is_in(outcome_kinds))
            .filter(Message::USER_ID.is_null())
            .filter(Message::STATUS.is_in(finished))
            .filter(Message::CREATED_AT.lt(at - Duration::from_days(PRIVATE_ADDRESS_DAYS)))
            .filter(Message::ADDRESS.is_not_null())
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
        let rekeyed =
            rekey_raw_recipients(sweep, at - Duration::from_days(config.retention_days)).await?;
        Ok(Purged { blanked, expired, done, rekeyed })
    }
}

/// Khoá người nhận của địa chỉ thô (bản băm email / số điện thoại — băm số điện thoại dò ngược được) cũng là dữ liệu
/// cá nhân: quá hạn thì thay bằng `purged:<id tin>` (duy nhất từng dòng, nên không đụng khoá unique
/// `(tenant_id, kind, dedupe_key, recipient_key, channel)`; chuỗi rỗng chung thì hai dòng cùng khoá sẽ trùng). Lọc theo
/// tiền tố, không theo `address`: dòng kênh bị bỏ qua không có địa chỉ nhưng vẫn mang khoá. Mỗi lô một transaction
/// ngắn (không giữ khoá ghi của cả database suốt lượt dọn), đi tiếp theo `id` (keyset); dừng giữa chừng thì lượt sau làm
/// tiếp. Gửi lại cùng yêu cầu sau hạn lưu thì gửi thêm một lần (không còn gì để nhận ra người nhận cũ).
async fn rekey_raw_recipients(sweep: AllTenants<'_>, cutoff: Timestamp) -> Result<u64, Error> {
    let mut rekeyed = 0;
    for prefix in ["email:", "phone:"] {
        let mut after = None;
        loop {
            let transaction = sweep.begin_write().await?;
            let mut query = transaction
                .find::<Message>()
                .filter(Message::CREATED_AT.lt(cutoff))
                .filter(Message::RECIPIENT_KEY.starts_with_verbatim(prefix));
            if let Some(after) = after {
                query = query.filter(Message::ID.gt(after));
            }
            let rows = query.order_asc(Message::ID).limit(PURGE_BATCH).all().await?;
            for row in &rows {
                rekeyed += transaction
                    .update::<Message>()
                    .set(Message::RECIPIENT_KEY, format!("purged:{}", row.id))
                    .filter(Message::ID.eq(row.id))
                    .exec()
                    .await?;
            }
            transaction.commit().await?;
            match rows.last() {
                Some(last) if (rows.len() as u64) == PURGE_BATCH => after = Some(last.id),
                _ => break,
            }
        }
    }
    Ok(rekeyed)
}

/// Job dọn theo hạn khi module đang tắt (chế độ nghỉ; `DormantContext::retention_job`): cùng việc với
/// lúc bật, chỉ cần cấu hình — địa chỉ nhận và hộp thư quá hạn lưu không được giữ chỉ vì module tắt.
pub(crate) struct DormantPurgeJob(pub NotificationsConfig);

#[autoxide_kernel::async_trait]
impl JobHandler for DormantPurgeJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&crate::cross_tenant::PURGE)?;
        let Purged { blanked, expired, done, rekeyed } = purge(&self.0, sweep, now()).await?;
        tracing::info!(blanked, expired, done, rekeyed, "notifications purged (module turned off)");
        Ok(())
    }
}

/// Bộ chạy lịch dọn hằng ngày.
pub(crate) struct PurgeJob(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for PurgeJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&crate::cross_tenant::PURGE)?;
        let Purged { blanked, expired, done, rekeyed } = self.0.purge(sweep, now()).await?;
        tracing::info!(blanked, expired, done, rekeyed, "notifications purged");
        Ok(())
    }
}
