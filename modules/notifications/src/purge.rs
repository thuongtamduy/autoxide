//! Dọn theo hạn lưu (job `notifications.purge`, chạy hằng ngày, một job cho cả database): xoá địa chỉ, tham số, link, cc /
//! bcc / đính kèm của mọi kênh (tin trong ứng dụng và tin đẩy không có địa chỉ nhưng tham số vẫn là dữ liệu cá nhân) và khoá
//! người nhận của địa chỉ thô trong nhật ký gửi cũ; xoá dòng hộp thư quá hạn và tin đã xong quá [`DONE_RETENTION_DAYS`] ngày. Tin người nhận đã
//! lưu (`saved`) được giữ. Chạy lại vô hại: chỉ so cột thời gian của từng dòng.

use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::time::{Duration, Timestamp};

use crate::config::NotificationsConfig;
use crate::entity::{Inbox, Message};
use crate::service::NotificationsService;
use uuid::Uuid;

pub(crate) const PURGE: &str = "notifications.purge";

/// Số ngày giữ tin người nhận đã đánh dấu xong, tính từ lúc đánh dấu.
pub(crate) const DONE_RETENTION_DAYS: i64 = 90;

/// Tham số của tin đã dọn (cũng là của tin không có tham số nào).
pub(crate) const BLANK_PARAMS: &str = "{}";

/// Số dòng mỗi lô (một transaction) khi xoá nội dung và khi thay khoá người nhận của địa chỉ thô quá hạn; test dùng lô nhỏ để đi qua nhiều lô.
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

/// Dọn theo hạn lưu trên cả database (mọi khách). `sweep` là handle quét mọi khách
/// (`JobContext::sweep_all_tenants`): việc nền chủ ý không lọc khách, chỉ so cột thời gian của từng dòng. Dùng chung cho
/// module bật (service) và tắt ([`DormantPurgeJob`]).
async fn purge(
    config: &NotificationsConfig,
    sweep: AllTenants<'_>,
    at: Timestamp,
) -> Result<Purged, Error> {
    let cutoff = at - Duration::from_days(config.retention_days);
    let transaction = sweep.begin_write().await?;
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
    let blanked = blank_messages(sweep, cutoff).await?;
    let rekeyed = rekey_raw_recipients(sweep, cutoff).await?;
    Ok(Purged { blanked, expired, done, rekeyed })
}

/// Xoá nội dung (địa chỉ, tham số, link, phần thêm của email) của tin ghi trước `cutoff`, mọi kênh và mọi trạng thái; dòng
/// nhật ký ở lại. Mỗi lô đọc ID ngoài transaction ghi (lô cuối đi qua mọi dòng cũ đã dọn, trên SQLite không được giữ khoá ghi
/// suốt lúc đó) rồi xoá trong một transaction ngắn, đi tiếp theo `id`: lần chạy đầu sau nâng cấp có thể phải dọn cả nhật ký cũ
/// mà không giữ khoá ghi của database suốt lượt. Dừng giữa chừng thì lượt sau làm tiếp.
async fn blank_messages(sweep: AllTenants<'_>, cutoff: Timestamp) -> Result<u64, Error> {
    let mut blanked = 0;
    let mut after = None;
    loop {
        let read = sweep.read_latest();
        let mut query = read.find::<Message>().filter(Message::CREATED_AT.lt(cutoff)).filter(
            Cond::any()
                .with(Message::ADDRESS.is_not_null())
                .with(Message::PARAMS.ne(BLANK_PARAMS.to_owned()))
                .with(Message::LINK.is_not_null())
                .with(Message::MAIL_EXTRAS.is_not_null()),
        );
        if let Some(after) = after {
            query = query.filter(Message::ID.gt(after));
        }
        let ids: Vec<(Uuid,)> =
            query.order_asc(Message::ID).select((Message::ID,)).limit(PURGE_BATCH).all().await?;
        let ids: Vec<Uuid> = ids.into_iter().map(|(id,)| id).collect();
        let last = ids.last().copied();
        let full = ids.len() as u64 == PURGE_BATCH;
        if last.is_some() {
            let transaction = sweep.begin_write().await?;
            blanked += transaction
                .update::<Message>()
                .set(Message::ADDRESS, None)
                .set(Message::PARAMS, BLANK_PARAMS.to_owned())
                .set(Message::LINK, None)
                .set(Message::MAIL_EXTRAS, None)
                .filter(Message::ID.is_in(ids))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        if !full {
            return Ok(blanked);
        }
        after = last;
    }
}

/// Khoá người nhận của địa chỉ thô (HMAC theo khách của email / số điện thoại) vẫn là dữ liệu cá nhân, không giữ quá
/// hạn lưu: quá hạn thì thay bằng `purged:<id tin>` (duy nhất từng dòng, nên không đụng khoá unique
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
        let Purged { blanked, expired, done, rekeyed } =
            purge(&self.0, sweep, Timestamp::now()).await?;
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
        let Purged { blanked, expired, done, rekeyed } =
            self.0.purge(sweep, Timestamp::now()).await?;
        tracing::info!(blanked, expired, done, rekeyed, "notifications purged");
        Ok(())
    }
}
