//! Lịch dọn mỗi ngày (`webhooks.cleanup`): xoá lần gửi cũ hơn [`KEEP_DELIVERIES_DAYS`] ngày, lịch sử lần thử quá hạn
//! giữ (`AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS`), thân lần gửi quá hạn giữ (`AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`) và
//! secret cũ đã hết thời gian chồng.

use autoxide_kernel::db::{AllTenants, Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::delivery::{KEEP_DELIVERIES_DAYS, STATUS_PENDING};
use crate::entity::{AttemptRow, DeliveryRow, EndpointRow};
use crate::service::first_id_at;

/// Lịch dọn (mỗi database một job mỗi ngày) xoá dữ liệu quá hạn giữ của mọi khách trên database đó.
pub(crate) const CLEANUP_REASON: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "webhooks.cleanup",
        "The daily cleanup (one job per database) deletes the webhook deliveries, attempts, delivery bodies and \
         overlapping old secrets past their retention, for every tenant on that database.",
    );

/// Số dòng xoá mỗi transaction của lịch dọn.
pub(crate) const CLEANUP_BATCH: u64 = 500;

/// Xoá lần gửi và lần thử cũ của mọi khách trên database job đang quét (index `_sweep_idx`).
pub(crate) struct Cleanup {
    /// Lần thử giữ ngần này ngày (tối đa [`KEEP_DELIVERIES_DAYS`]: lần gửi bị xoá thì lần thử của nó đi theo).
    pub keep_attempts_days: i64,
    /// Thân lần gửi (payload event, có thể chứa dữ liệu cá nhân) giữ ngần này ngày kể từ khi không còn cần.
    pub keep_bodies_days: i64,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&CLEANUP_REASON)?;
        // Lần thử trước: theo index `attempted_at`, không để việc xoá lần gửi phải kéo theo nhiều dòng.
        let before = Timestamp::now() - Duration::from_hours(24 * self.keep_attempts_days);
        let mut attempts = 0;
        loop {
            // `read_latest`: bản sao đọc trễ thì lô sau trả lại đúng các dòng vừa xoá, vòng lặp không dừng.
            let ids: Vec<(Uuid,)> = all
                .read_latest()
                .find::<AttemptRow>()
                .filter(AttemptRow::ATTEMPTED_AT.lt(before))
                .select((AttemptRow::ID,))
                .limit(CLEANUP_BATCH)
                .all()
                .await?;
            if ids.is_empty() {
                break;
            }
            let transaction = all.begin_write().await?;
            attempts += transaction
                .delete::<AttemptRow>()
                .filter(AttemptRow::ID.is_in(ids.into_iter().map(|(id,)| id)))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        tracing::info!(deleted = attempts, "old webhook delivery attempts removed");

        let bodies = self.remove_bodies(&all).await? + self.remove_unmarked_bodies(&all).await?;
        tracing::info!(removed = bodies, "webhook delivery bodies past retention removed");

        let before = Timestamp::now() - Duration::from_hours(24 * KEEP_DELIVERIES_DAYS);
        let deleted = remove_deliveries(&all, before).await?;
        tracing::info!(deleted, "old webhook deliveries removed");
        // Secret cũ đã hết thời gian chồng: không ký nữa (bộ gửi tự bỏ qua), xoá khỏi database. Vài dòng mỗi ngày.
        let transaction = all.begin_write().await?;
        let expired = transaction
            .update::<EndpointRow>()
            .set(EndpointRow::PREVIOUS_SECRET, None)
            .set(EndpointRow::PREVIOUS_SECRET_EXPIRES_AT, None)
            .filter(EndpointRow::PREVIOUS_SECRET_EXPIRES_AT.lt(Some(Timestamp::now())))
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(expired, "expired previous webhook secrets removed");
        Ok(())
    }
}

/// Xoá lần gửi đã xong tạo trước `before`. Theo lô, mỗi lô một transaction ngắn: một câu xoá hàng triệu dòng giữ khoá ghi
/// (SQLite: của cả database) suốt lúc chạy. Lần thử còn lại của lần gửi bị xoá theo (khoá ngoại `ON DELETE CASCADE`).
async fn remove_deliveries(all: &AllTenants<'_>, before: Timestamp) -> Result<u64, Error> {
    let mut deleted = 0;
    loop {
        let ids = pick_deliveries(all, before).await?;
        // Hết việc khi lô CHỌN được không đầy; số dòng XOÁ được có thể nhỏ hơn mà vẫn còn lô sau. Vòng lặp luôn dừng: dòng
        // đã chọn thì hoặc bị xoá, hoặc thôi thoả điều kiện.
        let last = (ids.len() as u64) < CLEANUP_BATCH;
        deleted += delete_deliveries(all, before, ids).await?;
        if last {
            return Ok(deleted);
        }
    }
}

/// Lần gửi `pending` (job còn chờ, vd module đang tắt) giữ lại; job bỏ cuộc thì `gave_up` đã đặt nó `failed`.
fn finished_before(before: Timestamp) -> Cond<DeliveryRow> {
    Cond::all()
        .with(DeliveryRow::CREATED_AT.lt(before))
        .with(DeliveryRow::STATUS.ne(STATUS_PENDING.to_owned()))
}

/// Một lô lần gửi đã xong tạo trước `before`. `read_latest`: bản sao đọc trễ thì lô sau trả lại đúng các dòng vừa xoá,
/// vòng lặp không dừng.
pub(crate) async fn pick_deliveries(
    all: &AllTenants<'_>,
    before: Timestamp,
) -> Result<Vec<Uuid>, Error> {
    let ids: Vec<(Uuid,)> = all
        .read_latest()
        .find::<DeliveryRow>()
        .filter(finished_before(before))
        .select((DeliveryRow::ID,))
        .limit(CLEANUP_BATCH)
        .all()
        .await?;
    Ok(ids.into_iter().map(|(id,)| id).collect())
}

/// Xoá các lần gửi `ids` còn thoả điều kiện đã chọn: lần gửi vừa được mở lại (`pending`) giữa câu đọc và câu xoá thì ở lại.
pub(crate) async fn delete_deliveries(
    all: &AllTenants<'_>,
    before: Timestamp,
    ids: Vec<Uuid>,
) -> Result<u64, Error> {
    if ids.is_empty() {
        return Ok(0);
    }
    let transaction = all.begin_write().await?;
    let deleted = transaction
        .delete::<DeliveryRow>()
        .filter(DeliveryRow::ID.is_in(ids))
        .filter(finished_before(before))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(deleted)
}

impl Cleanup {
    /// Xoá thân (và phần đầu câu trả lời) của lần gửi đã không cần thân quá [`Cleanup::keep_bodies_days`] ngày; giữ
    /// dòng lần gửi (trạng thái, mã HTTP, thời điểm). Theo lô qua index `webhooks_delivery_body_sweep_idx`: thân đã
    /// xoá thì `body_kept_since` về `NULL`, lô sau không quét lại.
    async fn remove_bodies(&self, all: &AllTenants<'_>) -> Result<u64, Error> {
        let before = Timestamp::now() - Duration::from_days(self.keep_bodies_days);
        let mut removed = 0;
        loop {
            let ids: Vec<(Uuid,)> = all
                .read_latest()
                .find::<DeliveryRow>()
                .filter(DeliveryRow::BODY_KEPT_SINCE.lt(Some(before)))
                .select((DeliveryRow::ID,))
                .limit(CLEANUP_BATCH)
                .all()
                .await?;
            if ids.is_empty() {
                return Ok(removed);
            }
            let transaction = all.begin_write().await?;
            removed += transaction
                .update::<DeliveryRow>()
                .set(DeliveryRow::BODY, String::new())
                .set(DeliveryRow::RESPONSE_BODY, None)
                .set(DeliveryRow::BODY_KEPT_SINCE, None)
                .filter(DeliveryRow::ID.is_in(ids.into_iter().map(|(id,)| id)))
                // Lần gửi vừa được mở lại (gửi lại) giữa câu đọc và câu ghi thì cột đã về `NULL`: không đụng.
                .filter(DeliveryRow::BODY_KEPT_SINCE.lt(Some(before)))
                .exec()
                .await?;
            transaction.commit().await?;
        }
    }

    /// Như [`remove_bodies`](Self::remove_bodies), cho lần gửi đã xong mà không có mốc `body_kept_since`: ghi trước khi
    /// có cột, hay do máy chủ bản cũ ghi xong trong lúc nâng cấp dần. Mốc là lần thử cuối (không có thì lúc tạo). Đi
    /// một lượt theo khoá chính trong khoảng `id` (UUIDv7) của lần gửi còn giữ mà đã đủ cũ — mỗi lô đi tiếp từ `id`
    /// cuối của lô trước, không quét lại.
    ///
    /// Bước chuyển tiếp: gỡ được (cùng lời gọi trong `run`) khi mọi bản đang chạy đều đã ghi `body_kept_since` lúc
    /// xong — tức sau bản phát hành có cột này cộng [`KEEP_DELIVERIES_DAYS`] ngày (dòng cũ hơn đã bị xoá), và từ 1.x
    /// không còn nâng cấp nhảy từ bản trước cột.
    async fn remove_unmarked_bodies(&self, all: &AllTenants<'_>) -> Result<u64, Error> {
        let before = Timestamp::now() - Duration::from_days(self.keep_bodies_days);
        // Lần thử cuối (hay lúc tạo) trước `before` thì lúc tạo cũng trước đó: cận trên của `id`. Cận dưới: lần gửi
        // cũ hơn hạn giữ lần gửi đã bị xoá (độ lệch một ngày cho đồng hồ, như cận `id` của bộ lọc).
        let slack = Duration::from_days(1);
        let mut after =
            first_id_at(Timestamp::now() - Duration::from_days(KEEP_DELIVERIES_DAYS) - slack);
        let upper = first_id_at(before + slack);
        let unmarked = || {
            Cond::all()
                .with(DeliveryRow::BODY_KEPT_SINCE.is_null())
                .with(DeliveryRow::STATUS.ne(STATUS_PENDING.to_owned()))
                .with(DeliveryRow::BODY.ne(String::new()))
                .with(
                    Cond::any().with(DeliveryRow::LAST_ATTEMPT_AT.lt(Some(before))).with(
                        Cond::all()
                            .with(DeliveryRow::LAST_ATTEMPT_AT.is_null())
                            .with(DeliveryRow::CREATED_AT.lt(before)),
                    ),
                )
        };
        let mut removed = 0;
        loop {
            let ids: Vec<(Uuid,)> = all
                .read_latest()
                .find::<DeliveryRow>()
                .filter(DeliveryRow::ID.gt(after))
                .filter(DeliveryRow::ID.lt(upper))
                .filter(unmarked())
                .order_asc(DeliveryRow::ID)
                .select((DeliveryRow::ID,))
                .limit(CLEANUP_BATCH)
                .all()
                .await?;
            let Some(&(last,)) = ids.last() else {
                return Ok(removed);
            };
            after = last;
            let transaction = all.begin_write().await?;
            removed += transaction
                .update::<DeliveryRow>()
                .set(DeliveryRow::BODY, String::new())
                .set(DeliveryRow::RESPONSE_BODY, None)
                .filter(DeliveryRow::ID.is_in(ids.into_iter().map(|(id,)| id)))
                // Lần gửi vừa được gửi lại giữa câu đọc và câu ghi thì không còn khớp: không đụng.
                .filter(unmarked())
                .exec()
                .await?;
            transaction.commit().await?;
        }
    }
}
