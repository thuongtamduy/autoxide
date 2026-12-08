//! Job định kỳ của `promotions`. Lịch chạy theo database (không có khách): mỗi job tìm khách có
//! việc tới hạn trong database đó (quét mọi khách bằng `JobContext::sweep_all_tenants`, lý do khai trong manifest)
//! rồi mở ngữ cảnh khách (`TenantDirectory::open_other_tenant`, cùng lý do) trước khi gọi service. Mọi việc đổi có điều kiện: hai worker chạy cùng lúc không làm hai lần.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::{Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::tenancy::{CrossTenant, TenantId};
use uuid::Uuid;

use crate::codes::{GenerateCodes, GenerateCodesJob};
use crate::entity::{promotion, redemption, reminder, voucher};
use crate::service::{PromotionsService, now};

pub(crate) const TICK: &str = "promotions.tick";
pub(crate) const EXPIRE_HOLDS: &str = "promotions.expire_holds";
pub(crate) const EXPIRE_VOUCHERS: &str = "promotions.expire_vouchers";
pub(crate) const SEND_REMINDERS: &str = "promotions.send_reminders";

// Lý do xuyên khách của các job định kỳ: lịch chạy theo database, việc tới hạn (theo giờ) nằm rải ở mọi khách trên
// database đó, nên mỗi job phải quét mọi khách để tìm khách có việc rồi làm trong ngữ cảnh của đúng khách đó.
const SWEEP_TICK: CrossTenant = CrossTenant::new(
    "promotions.tick",
    "Start and end the scheduled promotions of every tenant when their time comes.",
);
const SWEEP_HOLDS: CrossTenant = CrossTenant::new(
    "promotions.expire_holds",
    "Release the promotion holds of every tenant that expired before checkout finished.",
);
const SWEEP_VOUCHERS: CrossTenant = CrossTenant::new(
    "promotions.expire_vouchers",
    "Expire the vouchers of every tenant past their end time.",
);
const SWEEP_REMINDERS: CrossTenant = CrossTenant::new(
    "promotions.send_reminders",
    "Send the due promotion reminders of every tenant.",
);

/// Lý do xuyên khách của các job (khai trong `Manifest::cross_tenant`).
pub(crate) const CROSS_TENANT: [CrossTenant; 4] =
    [SWEEP_TICK, SWEEP_HOLDS, SWEEP_VOUCHERS, SWEEP_REMINDERS];

pub(crate) fn registrations(service: &Arc<PromotionsService>) -> Vec<JobRegistration> {
    use autoxide_kernel::job::Job;
    vec![
        JobRegistration::new(TICK, Arc::new(Tick(service.clone()))),
        JobRegistration::new(EXPIRE_HOLDS, Arc::new(ExpireHolds(service.clone()))),
        JobRegistration::new(EXPIRE_VOUCHERS, Arc::new(ExpireVouchers(service.clone()))),
        JobRegistration::new(SEND_REMINDERS, Arc::new(SendReminders(service.clone()))),
        JobRegistration::new(GenerateCodes::KIND, Arc::new(GenerateCodesJob(service.clone()))),
    ]
}

pub(crate) fn schedules() -> Vec<Schedule> {
    vec![
        Schedule::new(TICK, TICK, Duration::from_secs(60)),
        Schedule::new(EXPIRE_HOLDS, EXPIRE_HOLDS, Duration::from_secs(60)),
        Schedule::new(EXPIRE_VOUCHERS, EXPIRE_VOUCHERS, Duration::from_secs(3600)),
        Schedule::new(SEND_REMINDERS, SEND_REMINDERS, Duration::from_secs(60)),
    ]
}

/// Khách (trong database) có dòng khớp; tối đa 500 mỗi lượt.
fn tenants(rows: Vec<(TenantKey,)>) -> Vec<TenantId> {
    rows.into_iter()
        .map(|(key,)| key.as_uuid())
        .collect::<BTreeSet<Uuid>>()
        .into_iter()
        .take(500)
        .map(TenantId::from_uuid)
        .collect()
}

impl PromotionsService {
    async fn for_each_tenant<F, Fut>(
        &self,
        ids: Vec<TenantId>,
        kind: &str,
        reason: &CrossTenant,
        work: F,
    ) -> Result<(), Error>
    where
        F: Fn(autoxide_kernel::tenancy::TenantContext) -> Fut,
        Fut: std::future::Future<Output = Result<u64, Error>>,
    {
        for id in ids {
            let tenant = self.tenants.open_other_tenant(id, reason).await?;
            if let Err(error) = work(tenant).await {
                tracing::warn!(tenant_id = %id.as_uuid(), job = kind, error = %error, "promotion job failed for a tenant");
            }
        }
        Ok(())
    }
}

struct Tick(Arc<PromotionsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Tick {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let at = now();
        let rows = job
            .sweep_all_tenants(&SWEEP_TICK)?
            .read()
            .find::<promotion::Model>()
            .filter(
                Cond::any()
                    .with(
                        Cond::all()
                            .with(promotion::Model::STATUS.eq("scheduled".to_owned()))
                            .with(promotion::Model::STARTS_AT.lte(at)),
                    )
                    .with(
                        Cond::all()
                            .with(
                                promotion::Model::STATUS
                                    .is_in(["scheduled", "active", "paused"].map(str::to_owned)),
                            )
                            .with(promotion::Model::ENDS_AT.lte(at)),
                    ),
            )
            .limit(1000)
            .select((promotion::Model::TENANT_ID,))
            .all()
            .await?;
        let ids = tenants(rows);
        let service = &self.0;
        service
            .for_each_tenant(
                ids,
                TICK,
                &SWEEP_TICK,
                |tenant| async move { service.tick(&tenant).await },
            )
            .await
    }
}

struct ExpireHolds(Arc<PromotionsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ExpireHolds {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let rows = job
            .sweep_all_tenants(&SWEEP_HOLDS)?
            .read()
            .find::<redemption::Model>()
            .filter(redemption::Model::STATUS.eq("held".to_owned()))
            .filter(redemption::Model::EXPIRES_AT.lte(Some(now())))
            .limit(1000)
            .select((redemption::Model::TENANT_ID,))
            .all()
            .await?;
        let ids = tenants(rows);
        let service = &self.0;
        service
            .for_each_tenant(ids, EXPIRE_HOLDS, &SWEEP_HOLDS, |tenant| async move {
                service.expire_holds(&tenant).await
            })
            .await
    }
}

struct ExpireVouchers(Arc<PromotionsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ExpireVouchers {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let rows = job
            .sweep_all_tenants(&SWEEP_VOUCHERS)?
            .read()
            .find::<voucher::Model>()
            .filter(voucher::Model::STATUS.eq("available".to_owned()))
            .filter(voucher::Model::EXPIRES_AT.lte(now()))
            .limit(1000)
            .select((voucher::Model::TENANT_ID,))
            .all()
            .await?;
        let ids = tenants(rows);
        let service = &self.0;
        service
            .for_each_tenant(ids, EXPIRE_VOUCHERS, &SWEEP_VOUCHERS, |tenant| async move {
                service.expire_vouchers(&tenant).await
            })
            .await
    }
}

struct SendReminders(Arc<PromotionsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for SendReminders {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let rows = job
            .sweep_all_tenants(&SWEEP_REMINDERS)?
            .read()
            .find::<reminder::Model>()
            .filter(reminder::Model::SENT_AT.is_null())
            .filter(reminder::Model::REMIND_AT.lte(now()))
            .limit(1000)
            .select((reminder::Model::TENANT_ID,))
            .all()
            .await?;
        let ids = tenants(rows);
        let service = &self.0;
        service
            .for_each_tenant(ids, SEND_REMINDERS, &SWEEP_REMINDERS, |tenant| async move {
                service.send_reminders(&tenant).await
            })
            .await
    }
}
