//! Job và lịch của `shipping`. Mọi job chạy lại được (job chạy ít nhất một lần).

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::{Queries, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{Job, JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantId};
use autoxide_kernel::time::Duration as Span;
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::ShipmentStatus;
use crate::entity::{ShipmentRow, WebhookInboxRow};
use crate::service::{ShippingService, now};

pub(crate) const BOOK: &str = "shipping.book";
pub(crate) const CANCEL: &str = "shipping.cancel";
pub(crate) const PROCESS_WEBHOOK: &str = "shipping.process_webhook";
pub(crate) const RECONCILE_BOOKINGS: &str = "shipping.reconcile_bookings";
pub(crate) const POLL_TRACKING: &str = "shipping.poll_tracking";
pub(crate) const POST_COD: &str = "shipping.post_cod";
pub(crate) const SETTLE_COD: &str = "shipping.settle_cod";
pub(crate) const WRITE_OFF_COD: &str = "shipping.write_off_cod";
pub(crate) const COD_AGING: &str = "shipping.cod_aging";
pub(crate) const CLEANUP_INBOX: &str = "shipping.cleanup_webhook_inbox";

/// Webhook của hãng đã xử lý (thân thô, header) được giữ chừng này ngày để tra soát, rồi xoá.
pub(crate) const KEEP_INBOX_DAYS: i64 = 30;
/// Số dòng xoá mỗi transaction của lịch dọn.
const CLEANUP_BATCH: u64 = 500;

// Lý do xuyên khách của các lịch: lịch chạy một lần cho cả database (không có khách), việc tới hạn nằm rải ở mọi khách
// trên database đó — tìm bằng một lượt quét mọi khách, rồi xử lý từng dòng trong ngữ cảnh của đúng khách đó.
const SWEEP_BOOKINGS: CrossTenant = CrossTenant::new(
    "shipping.reconcile_bookings",
    "Ask the carrier again about the shipments of every tenant whose booking got stuck.",
);
const SWEEP_TRACKING: CrossTenant = CrossTenant::new(
    "shipping.poll_tracking",
    "Ask carriers without webhooks for the tracking of the moving shipments of every tenant.",
);
const SWEEP_COD: CrossTenant = CrossTenant::new(
    "shipping.cod_aging",
    "Find the tenants with cash on delivery collected but not settled in time, daily.",
);
const SWEEP_INBOX: CrossTenant = CrossTenant::new(
    "shipping.cleanup_webhook_inbox",
    "Delete the processed carrier webhooks of every tenant past their retention period (they may hold personal data).",
);

/// Lý do xuyên khách của các lịch (khai trong `Manifest::cross_tenant`).
pub(crate) const CROSS_TENANT: [CrossTenant; 4] =
    [SWEEP_BOOKINGS, SWEEP_TRACKING, SWEEP_COD, SWEEP_INBOX];

/// Ghi sổ cái khi giao xong có COD.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PostCod {
    pub shipment_id: Uuid,
}

impl Job for PostCod {
    const KIND: &'static str = POST_COD;
}

/// Ghi sổ cái cho một dòng bảng kê khớp.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct SettleCod {
    pub line_id: Uuid,
}

impl Job for SettleCod {
    const KIND: &'static str = SETTLE_COD;
}

/// Ghi sổ cái xoá khoản COD không thu được.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct WriteOffCod {
    pub discrepancy_id: Uuid,
}

impl Job for WriteOffCod {
    const KIND: &'static str = WRITE_OFF_COD;
}

/// Đặt vận đơn với hãng.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct BookShipment {
    pub shipment_id: Uuid,
}

impl Job for BookShipment {
    const KIND: &'static str = BOOK;
}

/// Huỷ vận đơn (đơn bị huỷ).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CancelShipment {
    pub shipment_id: Uuid,
}

impl Job for CancelShipment {
    const KIND: &'static str = CANCEL;
}

/// Áp một webhook đã lưu.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ProcessWebhook {
    pub inbox_id: Uuid,
}

impl Job for ProcessWebhook {
    const KIND: &'static str = PROCESS_WEBHOOK;
}

/// Job của module; `tenants` (cửa sang khách khác của `shipping`) cho các lịch quét mọi khách.
pub(crate) fn registrations(
    service: &Arc<ShippingService>,
    tenants: &TenantDirectory,
) -> Vec<JobRegistration> {
    let sweep = |reason| Sweep { service: service.clone(), tenants: tenants.clone(), reason };
    vec![
        JobRegistration::new(BOOK, Arc::new(Book(service.clone()))),
        JobRegistration::new(CANCEL, Arc::new(Cancel(service.clone()))),
        JobRegistration::new(PROCESS_WEBHOOK, Arc::new(Webhook(service.clone()))),
        JobRegistration::new(RECONCILE_BOOKINGS, Arc::new(Reconcile(sweep(SWEEP_BOOKINGS)))),
        JobRegistration::new(POLL_TRACKING, Arc::new(Poll(sweep(SWEEP_TRACKING)))),
        JobRegistration::new(POST_COD, Arc::new(Cod(service.clone()))),
        JobRegistration::new(SETTLE_COD, Arc::new(Settle(service.clone()))),
        JobRegistration::new(WRITE_OFF_COD, Arc::new(WriteOff(service.clone()))),
        JobRegistration::new(COD_AGING, Arc::new(Aging(sweep(SWEEP_COD)))),
        JobRegistration::new(CLEANUP_INBOX, Arc::new(InboxCleanup)),
    ]
}

pub(crate) fn schedules() -> Vec<Schedule> {
    vec![
        Schedule::new(RECONCILE_BOOKINGS, RECONCILE_BOOKINGS, Duration::from_secs(5 * 60)),
        Schedule::new(POLL_TRACKING, POLL_TRACKING, Duration::from_secs(30 * 60)),
        Schedule::new(COD_AGING, COD_AGING, Duration::from_secs(24 * 60 * 60)),
        Schedule::new(CLEANUP_INBOX, CLEANUP_INBOX, Duration::from_secs(24 * 60 * 60)),
    ]
}

/// Phần chung của các lịch quét mọi khách: service, cửa sang khách khác và lý do của lịch (cùng một lý do cho lượt
/// quét và cho việc mở khách của từng dòng tìm được).
struct Sweep {
    service: Arc<ShippingService>,
    tenants: TenantDirectory,
    reason: CrossTenant,
}

impl Sweep {
    /// Ngữ cảnh của khách sở hữu dòng `tenant` vừa quét được.
    async fn open(&self, tenant: TenantKey) -> Result<TenantContext, Error> {
        self.tenants.open_other_tenant(TenantId::from_uuid(tenant.as_uuid()), &self.reason).await
    }
}

fn tenant_of(job: &JobContext) -> Result<&TenantContext, Error> {
    job.tenant.as_ref().ok_or_else(|| Error::internal("shipping job without a tenant"))
}

fn payload<T: for<'de> Deserialize<'de>>(job: &JobContext) -> Result<T, Error> {
    serde_json::from_value(job.payload.clone()).map_err(Error::internal)
}

struct Book(Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Book {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let BookShipment { shipment_id } = payload(job)?;
        self.0.book(tenant_of(job)?, Actor::system(), shipment_id).await.map(|_| ())
    }
}

struct Cancel(Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Cancel {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let CancelShipment { shipment_id } = payload(job)?;
        match self.0.cancel(tenant_of(job)?, Actor::system(), shipment_id).await {
            // Hãng đã lấy hàng: không huỷ được; `orders` xử lý bằng hoàn hàng.
            Err(error) if error.code() == "shipping.cancel_too_late" => {
                tracing::warn!(shipment_id = %shipment_id, "an order was cancelled after the carrier picked up");
                Ok(())
            }
            other => other.map(|_| ()),
        }
    }
}

struct Webhook(Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Webhook {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let ProcessWebhook { inbox_id } = payload(job)?;
        self.0.process_webhook(tenant_of(job)?, inbox_id).await
    }
}

/// Quét vận đơn của mọi khách trong database của job theo trạng thái, tối đa 200 một lượt.
/// Vận đơn của mọi khách ở một trong `statuses`, đứng yên quá `older_than`, đi qua hãng (`carriers`: chỉ các
/// hãng này), lâu nhất trước, tối đa 200.
async fn due(
    job: &JobContext,
    reason: &CrossTenant,
    statuses: &[ShipmentStatus],
    older_than: Span,
    carriers: Option<Vec<String>>,
) -> Result<Vec<(TenantKey, Uuid)>, Error> {
    // Lịch chạy một lần cho cả database, tìm vận đơn cần hỏi lại của mọi khách; mỗi vận đơn sau đó xử lý qua
    // `TenantContext` của đúng khách.
    let sweep = job.sweep_all_tenants(reason)?;
    let read = sweep.read();
    let mut select = read
        .find::<ShipmentRow>()
        .filter(ShipmentRow::STATUS.is_in(statuses.iter().map(|status| status.as_str().to_owned())))
        .filter(ShipmentRow::CARRIER_ACCOUNT_ID.is_not_null())
        .filter(ShipmentRow::STATUS_AT.lte(now() - older_than));
    if let Some(carriers) = carriers {
        select = select.filter(ShipmentRow::CARRIER_CODE.is_in(carriers.into_iter().map(Some)));
    }
    select
        .order_asc(ShipmentRow::STATUS_AT)
        .limit(200)
        .select((ShipmentRow::TENANT_ID, ShipmentRow::ID))
        .all()
        .await
}

struct Reconcile(Sweep);

#[autoxide_kernel::async_trait]
impl JobHandler for Reconcile {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Sweep { service, reason, .. } = &self.0;
        for (tenant, id) in
            due(job, reason, &[ShipmentStatus::Booking], Span::from_mins(10), None).await?
        {
            let tenant = self.0.open(tenant).await?;
            if let Err(error) = service.reconcile_booking(&tenant, id).await {
                tracing::warn!(shipment_id = %id, error = %error, "cannot reconcile a stuck booking");
            }
        }
        Ok(())
    }
}

struct Poll(Sweep);

#[autoxide_kernel::async_trait]
impl JobHandler for Poll {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let moving = [
            ShipmentStatus::ReadyToShip,
            ShipmentStatus::PickedUp,
            ShipmentStatus::InTransit,
            ShipmentStatus::OutForDelivery,
            ShipmentStatus::DeliveryFailed,
            ShipmentStatus::Returning,
        ];
        // Chỉ hãng không gửi webhook mới cần hỏi: lọc ngay trong câu truy vấn — lọc sau khi lấy thì hơn 200 vận đơn
        // của hãng có webhook chiếm hết lượt, vận đơn của hãng chỉ hỏi định kỳ không bao giờ được hỏi.
        use crate::api::CarrierRegistry as _;
        let Sweep { service, reason, .. } = &self.0;
        let polled: Vec<String> = service
            .carriers
            .codes()
            .into_iter()
            .filter(|code| {
                service.carriers.get(code).is_some_and(|carrier| !carrier.capabilities().webhooks)
            })
            .map(str::to_owned)
            .collect();
        if polled.is_empty() {
            return Ok(());
        }
        for (tenant, id) in due(job, reason, &moving, Span::from_mins(30), Some(polled)).await? {
            let tenant = self.0.open(tenant).await?;
            if let Err(error) = service.refresh_tracking(&tenant, id).await {
                tracing::warn!(shipment_id = %id, error = %error, "cannot poll the carrier for tracking");
            }
        }
        Ok(())
    }
}

struct Cod(Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Cod {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let PostCod { shipment_id } = payload(job)?;
        self.0.post_cod(tenant_of(job)?, shipment_id).await
    }
}

struct Settle(Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Settle {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let SettleCod { line_id } = payload(job)?;
        self.0.post_settlement(tenant_of(job)?, line_id).await
    }
}

struct WriteOff(Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl JobHandler for WriteOff {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let WriteOffCod { discrepancy_id } = payload(job)?;
        self.0.post_write_off(tenant_of(job)?, discrepancy_id).await
    }
}

/// Lịch hằng ngày: khoản COD đã thu mà quá hạn chưa vào bảng kê → chênh lệch `overdue`.
struct Aging(Sweep);

#[autoxide_kernel::async_trait]
impl JobHandler for Aging {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Lịch hằng ngày cho cả database: khách nào còn COD đã thu; mỗi khách sau đó xử lý qua `TenantContext` của
        // đúng khách.
        let sweep = job.sweep_all_tenants(&self.0.reason)?;
        let tenants: Vec<(TenantKey,)> = sweep
            .read()
            .find::<ShipmentRow>()
            .filter(ShipmentRow::COD_STATUS.eq("collected".to_owned()))
            .select((ShipmentRow::TENANT_ID,))
            .group_by(ShipmentRow::TENANT_ID)
            .all()
            .await?;
        for (tenant,) in tenants {
            let tenant = self.0.open(tenant).await?;
            if let Err(error) = self.0.service.cod_aging(&tenant).await {
                tracing::warn!(error = %error, "cannot check overdue cash on delivery");
            }
        }
        Ok(())
    }
}

/// Xoá webhook của hãng đã xử lý (hay lỗi hẳn) cũ hơn [`KEEP_INBOX_DAYS`] ngày, mọi khách trên database của job.
/// Thân thô có thể mang tên, số điện thoại, địa chỉ người nhận: không giữ lâu hơn cần để tra soát. Webhook chưa xử
/// lý (`received`) giữ lại. Theo lô, mỗi lô một transaction ngắn (SQLite: không giữ khoá ghi lâu).
pub(crate) struct InboxCleanup;

#[autoxide_kernel::async_trait]
impl JobHandler for InboxCleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let before = now() - Span::from_hours(24 * KEEP_INBOX_DAYS);
        let all = job.sweep_all_tenants(&SWEEP_INBOX)?;
        let mut deleted = 0;
        loop {
            // `read_latest`: bản sao đọc trễ thì lô sau trả lại đúng các dòng vừa xoá, vòng lặp không dừng.
            let ids: Vec<(Uuid,)> = all
                .read_latest()
                .find::<WebhookInboxRow>()
                .filter(WebhookInboxRow::RECEIVED_AT.lt(before))
                .filter(WebhookInboxRow::STATUS.ne("received".to_owned()))
                .select((WebhookInboxRow::ID,))
                .limit(CLEANUP_BATCH)
                .all()
                .await?;
            if ids.is_empty() {
                break;
            }
            let transaction = all.begin_write().await?;
            deleted += transaction
                .delete::<WebhookInboxRow>()
                .filter(WebhookInboxRow::ID.is_in(ids.into_iter().map(|(id,)| id)))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        tracing::info!(deleted, "old carrier webhooks removed");
        Ok(())
    }
}
