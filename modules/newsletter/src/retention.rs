//! Job dọn dẹp hằng ngày `newsletter.cleanup`: xoá đăng ký chưa xác nhận quá
//! `AUTOXIDE_NEWSLETTER_UNCONFIRMED_DAYS`, xoá người đăng ký không còn đăng ký và lượt gửi nào
//! (người chỉ xin đăng ký mà không xác nhận), dọn token, nonce, bộ đếm đã hết hạn. Chạy lại bao
//! nhiêu lần cũng ra cùng kết quả.
//!
//! Job theo lịch chạy một lần cho mỗi database (bước 33): việc xoá đăng ký và người đăng ký (kèm
//! event) chạy theo từng khách có dữ liệu trên database đó; token, nonce và bộ đếm quét cả
//! database.

use autoxide_kernel::time::{Duration as Span, Timestamp};
use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Cond, Queries};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::antispam::SpamGuard;
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_kernel::unstable::tokens::OneTimeTokens;
use uuid::Uuid;

use crate::audience::subscribers::SubscriptionStatus;
use crate::config::NewsletterConfig;
use crate::entity::{DeliveryRow, SubscriberRow, SubscriptionRow};
use crate::events;
use crate::service::{MODULE, NewsletterService, now};
use autoxide_kernel::event::Change;

pub(crate) const CLEANUP: &str = "newsletter.cleanup";

/// Đã dọn những gì.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Cleaned {
    pub subscriptions: u64,
    pub subscribers: u64,
}

pub(crate) struct Cleanup {
    pub service: Arc<NewsletterService>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&crate::cross_tenant::CLEANUP)?;
        self.service.cleanup(all, now()).await.map(|_| ())
    }
}

/// Job dọn theo hạn khi module đang tắt (chế độ nghỉ, bước 70 P9; `DormantContext::retention_job`): cùng việc với
/// lúc bật, không có service — không ghi event (không ai giao event của module tắt), bộ chống spam của kernel dùng
/// nếu có (nonce không chứa dữ liệu cá nhân).
pub(crate) struct DormantCleanup {
    pub config: NewsletterConfig,
    /// Cửa sang khách khác của module tắt: mở khách của từng dòng quét được.
    pub tenants: TenantDirectory,
    pub guard: Option<Arc<SpamGuard>>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for DormantCleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tokens = OneTimeTokens::new(MODULE);
        let sweep = Sweep {
            config: &self.config,
            tenants: &self.tenants,
            tokens: &tokens,
            guard: self.guard.as_deref(),
            outbox: None,
        };
        let all = job.sweep_all_tenants(&crate::cross_tenant::CLEANUP)?;
        sweep.cleanup(all, now()).await.map(|_| ())
    }
}

/// Thứ việc dọn theo hạn cần: của service khi module bật, của phần "nghỉ" khi tắt.
pub(crate) struct Sweep<'a> {
    pub config: &'a NewsletterConfig,
    /// Mở khách của từng dòng quét được (lý do `newsletter.cleanup`).
    pub tenants: &'a TenantDirectory,
    pub tokens: &'a OneTimeTokens,
    /// Dọn nonce của bộ chống spam; thiếu thì bỏ qua.
    pub guard: Option<&'a SpamGuard>,
    /// Ghi event `newsletter.subscriptions_expired`; module tắt thì không.
    pub outbox: Option<&'a Outbox>,
}

impl NewsletterService {
    /// Bộ dọn theo hạn của module đang bật.
    pub(crate) fn sweep(&self) -> Sweep<'_> {
        Sweep {
            config: &self.config,
            tenants: &self.tenants,
            tokens: &self.tokens,
            guard: Some(&self.guard),
            outbox: Some(&self.outbox),
        }
    }

    /// Dọn database của `all` theo thời hạn, coi `now` là bây giờ (test truyền thời điểm tương lai).
    pub(crate) async fn cleanup(
        &self,
        all: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<Cleaned, Error> {
        self.sweep().cleanup(all, now).await
    }
}

impl Sweep<'_> {
    /// Dọn database của `all` (handle mọi khách, `JobContext::sweep_all_tenants`) theo thời hạn, coi `now` là bây giờ
    /// (test truyền thời điểm tương lai).
    pub(crate) async fn cleanup(
        &self,
        all: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<Cleaned, Error> {
        let mut cleaned = Cleaned::default();
        // Khách có người đăng ký hay đăng ký trên database này (quét cả database, qua index có
        // `tenant_id` đứng đầu).
        let read = all.read();
        let mut tenants: BTreeSet<Uuid> = read
            .find::<SubscriberRow>()
            .select((SubscriberRow::TENANT_ID,))
            .group_by(SubscriberRow::TENANT_ID)
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id.as_uuid())
            .collect();
        tenants.extend(
            read.find::<SubscriptionRow>()
                .select((SubscriptionRow::TENANT_ID,))
                .group_by(SubscriptionRow::TENANT_ID)
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id.as_uuid()),
        );
        for id in tenants {
            match self
                .tenants
                .open_other_tenant(TenantId::from_uuid(id), &crate::cross_tenant::CLEANUP)
                .await
            {
                Ok(tenant) => {
                    let part = self.cleanup_tenant(&tenant, now).await?;
                    cleaned.subscriptions += part.subscriptions;
                    cleaned.subscribers += part.subscribers;
                }
                // Khách đã bị xoá khỏi sổ: dữ liệu còn lại do việc xoá khách lo, không đoán ở đây.
                Err(error) => {
                    tracing::warn!(tenant_id = %id, error = %error, "newsletter cleanup skipped a tenant");
                }
            }
        }
        let write = all.begin_write().await?;
        self.tokens.purge(&write, now - Span::from_hours(24)).await?;
        if let Some(guard) = self.guard {
            guard.purge_nonces(&write, MODULE).await?;
        }
        write.commit().await?;
        // Bảng `newsletter_throttle` do kernel dọn (lượt dọn hằng giờ của job worker, `throttle::purge_all`).
        if cleaned != Cleaned::default() {
            tracing::info!(
                subscriptions = cleaned.subscriptions,
                subscribers = cleaned.subscribers,
                "newsletter cleanup"
            );
        }
        Ok(cleaned)
    }

    /// Phần dọn của khách `tenant`: đăng ký chưa xác nhận quá hạn, người không còn gì, kèm event.
    async fn cleanup_tenant(
        &self,
        tenant: &TenantContext,
        now: Timestamp,
    ) -> Result<Cleaned, Error> {
        let before = now - Span::from_hours(24 * (i64::from(self.config.unconfirmed_days)));
        let transaction = tenant.db().begin_write().await?;
        let unconfirmed = || {
            Cond::all()
                .with(
                    SubscriptionRow::STATUS.eq(SubscriptionStatus::Unconfirmed.as_str().to_owned()),
                )
                .with(SubscriptionRow::REQUESTED_AT.lt(before))
        };
        // Yêu cầu đăng ký lại của người đã huỷ mà không ai xác nhận: về lại "đã huỷ", giữ dấu từ chối (xoá dòng là
        // mất nó, lần nhập danh sách sau sẽ đăng ký lại người đó).
        transaction
            .update::<SubscriptionRow>()
            .set(SubscriptionRow::STATUS, SubscriptionStatus::Unsubscribed.as_str().to_owned())
            .set(SubscriptionRow::UPDATED_AT, now)
            .filter(unconfirmed())
            .filter(SubscriptionRow::UNSUBSCRIBED_AT.is_not_null())
            .exec()
            .await?;
        let subscriptions =
            transaction.delete::<SubscriptionRow>().filter(unconfirmed()).exec().await?;
        // Người không còn đăng ký nào, chưa từng được gửi gì, tạo trước mốc. Câu con cũng chỉ
        // xét dòng của khách này (handle của khách tự thêm bộ lọc).
        let subscribers = transaction
            .delete::<SubscriberRow>()
            .filter(SubscriberRow::CREATED_AT.lt(before))
            .filter(!SubscriberRow::ID.in_sub(transaction.sub(SubscriptionRow::SUBSCRIBER_ID)))
            .filter(!SubscriberRow::ID.in_sub(transaction.sub(DeliveryRow::SUBSCRIBER_ID)))
            .exec()
            .await?;
        if (subscriptions > 0 || subscribers > 0)
            && let Some(outbox) = self.outbox
        {
            let change =
                Change::new(Some(events::ExpiredSnapshot { subscriptions, subscribers }), None);
            outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    None,
                    &events::SubscriptionsExpired(change),
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(Cleaned { subscriptions, subscribers })
    }
}
