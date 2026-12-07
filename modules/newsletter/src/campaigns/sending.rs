//! Gửi chiến dịch bằng hai loại job:
//!
//! 1. `newsletter.prepare` chụp người nhận: duyệt các đăng ký `confirmed` của danh sách theo
//!    `subscriber_id` (keyset), chèn một dòng `pending` vào `newsletter_deliveries` cho mỗi người,
//!    mỗi khúc một transaction ngắn (SQLite chỉ có một người ghi). Chèn bằng `ON CONFLICT DO
//!    NOTHING`: chạy lại không sinh dòng trùng. Chạy quá lâu thì đưa job tiếp theo (từ chỗ đã
//!    dừng) vào hàng đợi. Xong thì đưa job gửi lô đầu vào hàng đợi.
//! 2. `newsletter.send` gửi một lô: lấy tối đa `AUTOXIDE_NEWSLETTER_BATCH_SIZE` dòng `pending`,
//!    kiểm lại ngay trước khi gửi (bị chặn, đã huỷ, bị khoá, quá giới hạn thư quảng cáo →
//!    `skipped`), rồi với mỗi dòng: **nhận** dòng bằng một câu `UPDATE … WHERE status = 'pending'
//!    AND unsubscribe_token_hash IS NULL` (đúng một worker thắng, trên cả hai database), đưa mail
//!    vào hàng đợi của module `mail` với `dedupe_key` = ID lượt gửi, rồi đánh `sent`. Xong lô thì
//!    hẹn lô sau theo tốc độ cấu hình (`run_at`); hết dòng `pending` thì chiến dịch thành `sent`.
//!
//! Không gửi trùng: job chạy lại hay hai worker chạy song song cùng một lô thì chỉ một bên nhận
//! được mỗi dòng; mail module `mail` còn chặn thêm một lớp bằng `dedupe_key`. Khe hở còn lại
//! (worker chết sau khi đưa mail vào hàng đợi, trước khi đánh `sent`) được xử theo kiểu "nhiều
//! nhất một lần": dòng đã nhận quá thời hạn giữ job (300 giây) mà vẫn `pending` thì thành
//! `failed` với lỗi `interrupted` — không gửi lại vì không biết mail đã đi hay chưa.
//!
//! Một lô chỉ là vài trăm lần ghi vào database (đưa mail vào hàng đợi), nên xong rất xa dưới
//! 240 giây — job queue coi job giữ quá 300 giây là chết.

use autoxide_kernel::time::{Duration as Span, Timestamp};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use autoxide_kernel::db::{Expr, Queries, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::audience::lists::List;
use crate::audience::subscribers::{SubscriberStatus, SubscriptionStatus};
use crate::campaigns::{CampaignStatus, summary};
use crate::entity::{CampaignRow, DeliveryRow, SubscriberRow, SubscriptionRow, SuppressionRow};
use crate::events;
use crate::service::{NewsletterService, now};
use autoxide_kernel::event::Change;

pub(crate) const PREPARE: &str = "newsletter.prepare";
pub(crate) const SEND: &str = "newsletter.send";
/// Số người chụp mỗi transaction.
const PREPARE_CHUNK: u64 = 500;
/// Job chụp chạy quá chừng này thì nhường cho job tiếp theo.
const PREPARE_BUDGET: Duration = Duration::from_secs(60);
/// Thời hạn job queue giữ một job: dòng đã nhận quá chừng này là của worker đã chết.
const LEASE_SECONDS: i64 = 300;

/// Where one recipient of a campaign is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeliveryStatus {
    Pending,
    Sent,
    Failed,
    Skipped,
}

impl DeliveryStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            DeliveryStatus::Pending => "pending",
            DeliveryStatus::Sent => "sent",
            DeliveryStatus::Failed => "failed",
            DeliveryStatus::Skipped => "skipped",
        }
    }

    pub(crate) fn stored(raw: &str) -> DeliveryStatus {
        match raw {
            "sent" => DeliveryStatus::Sent,
            "failed" => DeliveryStatus::Failed,
            "skipped" => DeliveryStatus::Skipped,
            _ => DeliveryStatus::Pending,
        }
    }
}

/// Job chụp người nhận của chiến dịch, lượt `run`, từ sau người đăng ký `after`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PrepareJob {
    pub campaign_id: Uuid,
    pub run: i32,
    pub after: Option<Uuid>,
}

impl Job for PrepareJob {
    const KIND: &'static str = PREPARE;
}

/// Job gửi lô thứ `seq` của chiến dịch, lượt `run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SendJob {
    pub campaign_id: Uuid,
    pub run: i32,
    pub seq: u32,
}

impl Job for SendJob {
    const KIND: &'static str = SEND;
}

pub(crate) struct Preparer(pub Arc<NewsletterService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Preparer {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("newsletter prepare job without a tenant"))?;
        let job: PrepareJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.prepare(tenant, &job).await
    }
}

pub(crate) struct Sender(pub Arc<NewsletterService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Sender {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("newsletter send job without a tenant"))?;
        let job: SendJob = serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.send_batch(tenant, &job).await.map(|_| ())
    }
}

/// Lô vừa gửi được gì.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Batch {
    pub sent: u64,
    pub skipped: u64,
    pub failed: u64,
    /// Chiến dịch vừa xong.
    pub finished: bool,
}

impl NewsletterService {
    /// Chiến dịch còn ở lượt `run` và đang gửi không (đọc lại mỗi khúc: tạm dừng có hiệu lực ngay).
    async fn still_sending(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        run: i32,
    ) -> Result<Option<CampaignRow>, Error> {
        // Bản mới nhất: bản sao đọc trễ chưa thấy lệnh tạm dừng / huỷ thì job cứ gửi tiếp.
        let row = tenant
            .db()
            .read_latest()
            .find::<CampaignRow>()
            .filter(CampaignRow::ID.eq(id))
            .one()
            .await?;
        Ok(row.filter(|row| {
            row.run == run && CampaignStatus::stored(&row.status) == CampaignStatus::Sending
        }))
    }

    /// Chạy job chụp người nhận.
    pub(crate) async fn prepare(
        &self,
        tenant: &TenantContext,
        job: &PrepareJob,
    ) -> Result<(), Error> {
        let Some(row) = tenant
            .db()
            .read_latest()
            .find::<CampaignRow>()
            .filter(CampaignRow::ID.eq(job.campaign_id))
            .one()
            .await?
        else {
            return Ok(());
        };
        if row.run != job.run {
            return Ok(());
        }
        match CampaignStatus::stored(&row.status) {
            CampaignStatus::Scheduled => self.start_scheduled(tenant, &row).await?,
            CampaignStatus::Sending => {}
            _ => return Ok(()),
        }
        let started = Instant::now();
        let mut after = job.after;
        loop {
            let Some(row) = self.still_sending(tenant, job.campaign_id, job.run).await? else {
                return Ok(());
            };
            // Bản mới nhất: người vừa nhập / vừa xác nhận phải có trong lượt chụp (bản sao đọc trễ chụp 0 người thì
            // chiến dịch thành `sent` mà không gửi thư nào).
            let read = tenant.db().read_latest();
            let mut select = read
                .find::<SubscriptionRow>()
                .filter(SubscriptionRow::LIST_ID.eq(row.list_id))
                .filter(
                    SubscriptionRow::STATUS.eq(SubscriptionStatus::Confirmed.as_str().to_owned()),
                )
                .order_asc(SubscriptionRow::SUBSCRIBER_ID)
                .limit(PREPARE_CHUNK);
            if let Some(after) = after {
                select = select.filter(SubscriptionRow::SUBSCRIBER_ID.gt(after));
            }
            let chunk: Vec<Uuid> = select
                .select((SubscriptionRow::SUBSCRIBER_ID,))
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .collect();
            let transaction = tenant.db().begin_write().await?;
            let Some(last) = chunk.last().copied() else {
                let marked = transaction
                    .update::<CampaignRow>()
                    .set(CampaignRow::PREPARED_AT, Some(now()))
                    .filter(CampaignRow::ID.eq(row.id))
                    .filter(CampaignRow::RUN.eq(job.run))
                    .exec()
                    .await?;
                if marked == 1 {
                    self.enqueue_send(&transaction, tenant, row.id, job.run, 0, None).await?;
                }
                transaction.commit().await?;
                return Ok(());
            };
            let now = now();
            let rows = chunk.iter().map(|subscriber_id| DeliveryRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                campaign_id: row.id,
                subscriber_id: *subscriber_id,
                status: DeliveryStatus::Pending.as_str().to_owned(),
                attempts: 0,
                unsubscribe_token_hash: None,
                claimed_at: None,
                sent_at: None,
                error: None,
                unsubscribed_at: None,
                created_at: now,
            });
            transaction
                .insert_many(rows)
                .on_conflict_do_nothing([
                    DeliveryRow::TENANT_ID.key(),
                    DeliveryRow::CAMPAIGN_ID.key(),
                    DeliveryRow::SUBSCRIBER_ID.key(),
                ])
                .exec()
                .await?;
            if started.elapsed() > PREPARE_BUDGET {
                self.enqueue_prepare(&transaction, tenant, row.id, job.run, Some(last), None)
                    .await?;
                transaction.commit().await?;
                return Ok(());
            }
            transaction.commit().await?;
            after = Some(last);
        }
    }

    /// Chiến dịch hẹn giờ tới giờ: `scheduled` → `sending`.
    async fn start_scheduled(
        &self,
        tenant: &TenantContext,
        row: &CampaignRow,
    ) -> Result<(), Error> {
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        let started = transaction
            .update::<CampaignRow>()
            .set(CampaignRow::STATUS, CampaignStatus::Sending.as_str().to_owned())
            .set(CampaignRow::STARTED_AT, Some(now))
            .set(CampaignRow::UPDATED_AT, now)
            .filter(CampaignRow::ID.eq(row.id))
            .filter(CampaignRow::STATUS.eq(CampaignStatus::Scheduled.as_str().to_owned()))
            .filter(CampaignRow::RUN.eq(row.run))
            .exec()
            .await?;
        if started == 1 {
            let mut after = row.clone();
            after.status = CampaignStatus::Sending.as_str().to_owned();
            let change = Change::new(Some(summary(row)), Some(summary(&after)));
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    events::campaign_subject(row.id),
                    &events::CampaignStarted(change),
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Chạy job gửi một lô.
    pub(crate) async fn send_batch(
        &self,
        tenant: &TenantContext,
        job: &SendJob,
    ) -> Result<Batch, Error> {
        let mut batch = Batch::default();
        let Some(row) = self.still_sending(tenant, job.campaign_id, job.run).await? else {
            return Ok(batch);
        };
        let list = self.find_list(tenant, row.list_id).await?;
        // Bản mới nhất: dòng `pending` vừa được job chụp người nhận ghi; bản sao đọc trễ không thấy chúng thì chiến dịch
        // bị đánh `sent` mà chưa gửi thư nào.
        let pending = tenant
            .db()
            .read_latest()
            .find::<DeliveryRow>()
            .filter(DeliveryRow::CAMPAIGN_ID.eq(row.id))
            .filter(DeliveryRow::STATUS.eq(DeliveryStatus::Pending.as_str().to_owned()))
            .order_asc(DeliveryRow::ID)
            .limit(u64::from(self.config.batch_size))
            .all()
            .await?;
        if pending.is_empty() {
            batch.finished = self.finish(tenant, &row, job.run).await?;
            return Ok(batch);
        }
        let now = now();
        let lease = now - Span::from_secs(LEASE_SECONDS);
        let mut fresh = Vec::new();
        for item in pending {
            match (item.unsubscribe_token_hash.is_some(), item.claimed_at) {
                (false, _) => fresh.push(item),
                // Đã có worker nhận mà quá thời hạn: không biết mail đã đi chưa — không gửi lại.
                (true, Some(claimed)) if claimed < lease => {
                    if self
                        .mark(tenant, item.id, DeliveryStatus::Failed, "interrupted", true)
                        .await?
                    {
                        batch.failed += 1;
                    }
                }
                // Worker khác đang gửi dòng này.
                (true, _) => {}
            }
        }
        // Trang lựa chọn và địa chỉ người gửi của khách: tính MỘT lần cho cả lô, không theo từng người nhận.
        let pages = self.campaign_pages(tenant, &row).await?;
        let checks = self.recipient_checks(tenant, &row, &list, &fresh, now).await?;
        let mut ads = checks.ads;
        for item in fresh {
            let Some(person) = checks.subscribers.get(&item.subscriber_id) else {
                self.mark(tenant, item.id, DeliveryStatus::Skipped, "erased", false).await?;
                batch.skipped += 1;
                continue;
            };
            let reason = if checks.suppressed.contains(&person.email) {
                Some("suppressed")
            } else if person.status == SubscriberStatus::Blocked.as_str() {
                Some("blocked")
            } else if !checks.confirmed.contains(&item.subscriber_id) {
                Some("unsubscribed")
            } else if checks
                .consented
                .as_ref()
                .is_some_and(|ids| !ids.contains(&item.subscriber_id))
            {
                // Sổ đồng ý chung không còn đồng ý (rút ở `compliance`).
                Some("consent_withdrawn")
            } else if row.advertising
                && self.config.advertising_max_per_day > 0
                && ads.get(&item.subscriber_id).copied().unwrap_or(0)
                    >= u64::from(self.config.advertising_max_per_day)
            {
                Some("advertising_limit")
            } else {
                None
            };
            if let Some(reason) = reason {
                if self.mark(tenant, item.id, DeliveryStatus::Skipped, reason, false).await? {
                    batch.skipped += 1;
                }
                continue;
            }
            // Trần chung 3 thư quảng cáo / 24 giờ tới một địa chỉ, cộng cả thư của `notifications`.
            let counted = row.advertising && self.marketing_limits.is_some();
            if counted && !self.reserve_marketing(tenant, &person.email, item.id, now).await? {
                if self
                    .mark(tenant, item.id, DeliveryStatus::Skipped, "advertising_limit", false)
                    .await?
                {
                    batch.skipped += 1;
                }
                continue;
            }
            let to = (person.email.as_str(), person.name.as_deref());
            match self.deliver(tenant, (&row, &list, &pages), &item, to).await? {
                Some(DeliveryStatus::Sent) => {
                    batch.sent += 1;
                    if row.advertising {
                        *ads.entry(item.subscriber_id).or_default() += 1;
                    }
                }
                Some(DeliveryStatus::Failed) => {
                    batch.failed += 1;
                    // Thư không đi: trả chỗ đã đếm.
                    if counted {
                        self.release_marketing(tenant, item.id).await?;
                    }
                }
                _ => {}
            }
        }
        // Lô sau, giãn theo tốc độ cấu hình.
        let millis = i64::from(self.config.batch_size) * 60_000
            / i64::from(Ord::max(self.config.send_rate_per_minute, 1));
        let next = Some(now + Span::from_millis(millis));
        let transaction = tenant.db().begin_write().await?;
        self.enqueue_send(&transaction, tenant, row.id, job.run, job.seq + 1, next).await?;
        transaction.commit().await?;
        tracing::info!(
            campaign_id = %row.id,
            sent = batch.sent,
            skipped = batch.skipped,
            failed = batch.failed,
            "newsletter batch handled"
        );
        Ok(batch)
    }

    /// Đếm thư quảng cáo tới `email` vào trần 24 giờ chung; `false`: đã đủ trần. Khoá theo dòng gửi nên lô chạy lại
    /// không đếm hai lần.
    async fn reserve_marketing(
        &self,
        tenant: &TenantContext,
        email: &str,
        item: Uuid,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let Some(limits) = &self.marketing_limits else {
            return Ok(true);
        };
        let reference = format!("newsletter:{item}");
        Ok(matches!(
            limits.reserve(tenant.id(), "email", email, &reference, at).await?,
            autoxide_compliance::api::MarketingAllowance::Allowed
        ))
    }

    async fn release_marketing(&self, tenant: &TenantContext, item: Uuid) -> Result<(), Error> {
        if let Some(limits) = &self.marketing_limits {
            limits.release(tenant.id(), &format!("newsletter:{item}")).await?;
        }
        Ok(())
    }

    /// Nhận dòng `item`, đưa mail vào hàng đợi, đánh `sent`. `None`: worker khác đã nhận.
    async fn deliver(
        &self,
        tenant: &TenantContext,
        (row, list, pages): (&CampaignRow, &List, &crate::tenant_config::CampaignPages),
        item: &DeliveryRow,
        to: (&str, Option<&str>),
    ) -> Result<Option<DeliveryStatus>, Error> {
        // Database giữ bản băm của phần thô; link mang khách (`autoxide_kernel::unstable::tenancy::link_token`).
        let token = autoxide_kernel::secret::random_token(32)?;
        let link = autoxide_kernel::unstable::tenancy::link_token(tenant, &token);
        let mail = match self.campaign_mail(row, list, to, pages, &link, Some(item.id)).await {
            Ok(mail) => mail,
            // Mẫu không dựng được với người nhận này (chiến dịch `template`): không thử lại.
            Err(error) if error.kind() == ErrorKind::Validation => {
                tracing::warn!(delivery_id = %item.id, code = error.code(), "newsletter campaign template failed for a recipient");
                self.mark(tenant, item.id, DeliveryStatus::Failed, "template_error", false).await?;
                return Ok(Some(DeliveryStatus::Failed));
            }
            Err(error) => return Err(error),
        };
        // Nhận dòng: một câu UPDATE có điều kiện, tự commit (transaction ngắn, trước khi gọi `mailer`).
        let claim = tenant.db().begin_write().await?;
        let claimed = claim
            .update::<DeliveryRow>()
            .set(DeliveryRow::UNSUBSCRIBE_TOKEN_HASH, Some(autoxide_kernel::secret::sha256(&token)))
            .set(DeliveryRow::CLAIMED_AT, Some(now()))
            .set_expr(DeliveryRow::ATTEMPTS, DeliveryRow::ATTEMPTS.expr() + Expr::value(1))
            .filter(DeliveryRow::ID.eq(item.id))
            .filter(DeliveryRow::STATUS.eq(DeliveryStatus::Pending.as_str().to_owned()))
            .filter(DeliveryRow::UNSUBSCRIBE_TOKEN_HASH.is_null())
            .exec()
            .await?;
        claim.commit().await?;
        if claimed != 1 {
            return Ok(None);
        }
        match self.mailer.send(tenant, mail).await {
            Ok(()) => {
                let done = tenant.db().begin_write().await?;
                done.update::<DeliveryRow>()
                    .set(DeliveryRow::STATUS, DeliveryStatus::Sent.as_str().to_owned())
                    .set(DeliveryRow::SENT_AT, Some(now()))
                    .filter(DeliveryRow::ID.eq(item.id))
                    .exec()
                    .await?;
                done.commit().await?;
                Ok(Some(DeliveryStatus::Sent))
            }
            // Địa chỉ không gửi được (sai dạng): không thử lại.
            Err(error) if error.kind() == ErrorKind::Validation => {
                self.mark(tenant, item.id, DeliveryStatus::Failed, "invalid_address", true).await?;
                Ok(Some(DeliveryStatus::Failed))
            }
            Err(error) => {
                // Không xếp được mail: trả dòng lại để lần chạy sau gửi.
                let release = tenant.db().begin_write().await?;
                release
                    .update::<DeliveryRow>()
                    .set(DeliveryRow::UNSUBSCRIBE_TOKEN_HASH, None)
                    .set(DeliveryRow::CLAIMED_AT, None)
                    .filter(DeliveryRow::ID.eq(item.id))
                    .filter(DeliveryRow::STATUS.eq(DeliveryStatus::Pending.as_str().to_owned()))
                    .exec()
                    .await?;
                release.commit().await?;
                Err(error)
            }
        }
    }

    /// Đánh dòng `id` (còn `pending`) sang `status` với lý do. `claimed`: dòng đã có worker
    /// nhận (`false`: chỉ đánh khi chưa ai nhận). Trả `true` nếu có đổi.
    async fn mark(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        status: DeliveryStatus,
        reason: &str,
        claimed: bool,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::STATUS, status.as_str().to_owned())
            .set(DeliveryRow::ERROR, Some(reason.to_owned()))
            .filter(DeliveryRow::ID.eq(id))
            .filter(DeliveryRow::STATUS.eq(DeliveryStatus::Pending.as_str().to_owned()));
        if !claimed {
            update = update.filter(DeliveryRow::UNSUBSCRIBE_TOKEN_HASH.is_null());
        }
        let changed = update.exec().await?;
        transaction.commit().await?;
        Ok(changed == 1)
    }

    /// Hết dòng `pending`: chiến dịch thành `sent`, kèm event có số đếm. Trả `true` nếu vừa xong.
    async fn finish(
        &self,
        tenant: &TenantContext,
        row: &CampaignRow,
        run: i32,
    ) -> Result<bool, Error> {
        let counts = self
            .delivery_counts_on(&tenant.db().read_latest(), &[row.id])
            .await?
            .remove(&row.id)
            .unwrap_or_default();
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        let finished = transaction
            .update::<CampaignRow>()
            .set(CampaignRow::STATUS, CampaignStatus::Sent.as_str().to_owned())
            .set(CampaignRow::FINISHED_AT, Some(now))
            .set(CampaignRow::UPDATED_AT, now)
            .filter(CampaignRow::ID.eq(row.id))
            .filter(CampaignRow::STATUS.eq(CampaignStatus::Sending.as_str().to_owned()))
            .filter(CampaignRow::RUN.eq(run))
            .exec()
            .await?;
        if finished == 1 {
            let mut campaign = summary(row);
            campaign.status = CampaignStatus::Sent.as_str().to_owned();
            let after = events::CampaignSentSnapshot {
                campaign,
                counts: events::CampaignCounts {
                    total: counts.total,
                    sent: counts.sent,
                    failed: counts.failed,
                    skipped: counts.skipped,
                },
            };
            let change = events::CampaignSentChange { before: summary(row), after };
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    events::campaign_subject(row.id),
                    &events::CampaignSent(change),
                )
                .await?;
            tracing::info!(campaign_id = %row.id, sent = counts.sent, "newsletter campaign sent");
        }
        transaction.commit().await?;
        Ok(finished == 1)
    }

    /// Đọc một lần cho cả lô: người đăng ký, ai còn `confirmed`, địa chỉ bị chặn, số thư quảng
    /// cáo mỗi người đã nhận trong 24 giờ.
    async fn recipient_checks(
        &self,
        tenant: &TenantContext,
        row: &CampaignRow,
        list: &List,
        items: &[DeliveryRow],
        now: Timestamp,
    ) -> Result<Checks, Error> {
        // Bản mới nhất: người vừa bị chặn, vừa huỷ đăng ký hay rút đồng ý (bản sao đọc trễ chưa thấy) không được nhận.
        let read = tenant.db().read_latest();
        let ids: Vec<Uuid> = items.iter().map(|item| item.subscriber_id).collect();
        if ids.is_empty() {
            return Ok(Checks::default());
        }
        let subscribers: HashMap<Uuid, SubscriberRow> = read
            .find::<SubscriberRow>()
            .filter(SubscriberRow::ID.is_in(ids.clone()))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, row))
            .collect();
        let confirmed: HashSet<Uuid> = read
            .find::<SubscriptionRow>()
            .filter(SubscriptionRow::LIST_ID.eq(list.row.id))
            .filter(SubscriptionRow::SUBSCRIBER_ID.is_in(ids.clone()))
            .filter(SubscriptionRow::STATUS.eq(SubscriptionStatus::Confirmed.as_str().to_owned()))
            .select((SubscriptionRow::SUBSCRIBER_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let emails: Vec<String> = subscribers.values().map(|row| row.email.clone()).collect();
        let suppressed: HashSet<String> = read
            .find::<SuppressionRow>()
            .filter(SuppressionRow::EMAIL.is_in(emails))
            .select((SuppressionRow::EMAIL,))
            .all()
            .await?
            .into_iter()
            .map(|(email,)| email)
            .collect();
        let mut ads = HashMap::new();
        if row.advertising && self.config.advertising_max_per_day > 0 {
            let since = now - Span::from_hours(24);
            let advertising = read.sub(CampaignRow::ID).filter(CampaignRow::ADVERTISING.eq(true));
            let sent: Vec<Uuid> = read
                .find::<DeliveryRow>()
                .filter(DeliveryRow::SUBSCRIBER_ID.is_in(ids))
                .filter(DeliveryRow::STATUS.eq(DeliveryStatus::Sent.as_str().to_owned()))
                .filter(DeliveryRow::SENT_AT.gt(Some(since)))
                .filter(DeliveryRow::CAMPAIGN_ID.in_sub(advertising))
                .select((DeliveryRow::SUBSCRIBER_ID,))
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .collect();
            for id in sent {
                *ads.entry(id).or_insert(0u64) += 1;
            }
        }
        // Sổ đồng ý chung: hỏi lại ngay trước khi gửi; sổ lỗi thì cả lô lỗi (job thử lại) — không
        // gửi khi không chứng minh được đồng ý.
        let people: Vec<(Uuid, String)> = subscribers
            .values()
            .filter(|row| confirmed.contains(&row.id))
            .map(|row| (row.id, row.email.clone()))
            .collect();
        let consented = self.consented(tenant, list.row.id, &people).await?.map(|answers| {
            people.iter().zip(answers).filter(|(_, yes)| *yes).map(|((id, _), _)| *id).collect()
        });
        Ok(Checks { subscribers, confirmed, suppressed, ads, consented })
    }
}

/// Dữ liệu kiểm lại trước khi gửi một lô.
#[derive(Debug, Default)]
struct Checks {
    subscribers: HashMap<Uuid, SubscriberRow>,
    confirmed: HashSet<Uuid>,
    suppressed: HashSet<String>,
    ads: HashMap<Uuid, u64>,
    /// Người còn đồng ý ở sổ chung; `None`: chương trình không có sổ.
    consented: Option<HashSet<Uuid>>,
}
