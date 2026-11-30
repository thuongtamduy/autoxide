//! Job theo lịch của điểm thưởng (bước 47 mục 3, 6). Lịch chạy theo database (không có khách): mỗi
//! job tìm khách có việc trong database đó rồi mở ngữ cảnh khách (`DatabaseRegistry::tenant`) trước
//! khi gọi service (D-198). Mọi việc đổi có điều kiện: hai worker cùng chạy không làm hai lần.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::tenancy::{TenantContext, TenantId};

use crate::entity::{
    gift_card, loyalty_rule, point_hold, voucher_program, wishlist_alert_batch,
    wishlist_alert_queue,
};
use crate::loyalty::ledger::{POST_LEDGER, PostLedgerJob};
use crate::service::{CustomersService, now};

pub(crate) const EXPIRE_POINTS: &str = "customers.expire_points";
pub(crate) const RELEASE_EXPIRED_HOLDS: &str = "customers.release_expired_holds";
pub(crate) const EVALUATE_TIERS: &str = "customers.evaluate_tiers";
pub(crate) const BIRTHDAY_VOUCHERS: &str = "customers.birthday_vouchers";
pub(crate) const STORED_VALUE_SWEEP: &str = "customers.stored_value_sweep";
pub(crate) use crate::wishlist_alerts::batches::SEND_WISHLIST_ALERTS;

const DAY: Duration = Duration::from_secs(24 * 3600);

pub(crate) fn registrations(service: &Arc<CustomersService>) -> Vec<JobRegistration> {
    vec![
        JobRegistration::new(POST_LEDGER, Arc::new(PostLedgerJob(service.clone()))),
        JobRegistration::new(
            crate::engagement::SEND_CART_REMINDER,
            Arc::new(crate::engagement::SendCartReminderJob(service.clone())),
        ),
        JobRegistration::new(
            crate::engagement::PURGE_RECENT_VIEWS,
            Arc::new(crate::engagement::PurgeRecentViewsJob(service.clone())),
        ),
        JobRegistration::new(
            EXPIRE_POINTS,
            Arc::new(Sweep { service: service.clone(), kind: EXPIRE_POINTS }),
        ),
        JobRegistration::new(
            RELEASE_EXPIRED_HOLDS,
            Arc::new(Sweep { service: service.clone(), kind: RELEASE_EXPIRED_HOLDS }),
        ),
        JobRegistration::new(
            EVALUATE_TIERS,
            Arc::new(Sweep { service: service.clone(), kind: EVALUATE_TIERS }),
        ),
        JobRegistration::new(
            STORED_VALUE_SWEEP,
            Arc::new(Sweep { service: service.clone(), kind: STORED_VALUE_SWEEP }),
        ),
        JobRegistration::new(
            SEND_WISHLIST_ALERTS,
            Arc::new(Sweep { service: service.clone(), kind: SEND_WISHLIST_ALERTS }),
        ),
        JobRegistration::new(
            BIRTHDAY_VOUCHERS,
            Arc::new(Sweep { service: service.clone(), kind: BIRTHDAY_VOUCHERS }),
        ),
    ]
}

pub(crate) fn schedules() -> Vec<Schedule> {
    vec![
        Schedule::new(EXPIRE_POINTS, EXPIRE_POINTS, DAY),
        // Chỗ giữ điểm của đơn chưa trả: mỗi 5 phút.
        Schedule::new(RELEASE_EXPIRED_HOLDS, RELEASE_EXPIRED_HOLDS, Duration::from_secs(300)),
        Schedule::new(EVALUATE_TIERS, EVALUATE_TIERS, DAY),
        // Báo yêu thích: gom lô mỗi giờ (D-233).
        Schedule::new(SEND_WISHLIST_ALERTS, SEND_WISHLIST_ALERTS, Duration::from_secs(3600)),
        Schedule::new(BIRTHDAY_VOUCHERS, BIRTHDAY_VOUCHERS, DAY),
        // Thẻ quà tặng / số dư (chỉ làm gì khi đã bật): chỗ giữ quá hạn, thẻ hết hạn.
        Schedule::new(STORED_VALUE_SWEEP, STORED_VALUE_SWEEP, Duration::from_secs(300)),
        Schedule::new(
            crate::engagement::PURGE_RECENT_VIEWS,
            crate::engagement::PURGE_RECENT_VIEWS,
            DAY,
        ),
    ]
}

/// Một lượt quét theo lịch của loại `kind`.
struct Sweep {
    service: Arc<CustomersService>,
    kind: &'static str,
}

impl Sweep {
    /// Khách trong database của job có việc của loại này.
    async fn tenants(&self, job: &JobContext) -> Result<Vec<TenantId>, Error> {
        // Lịch chạy theo database (không có khách): đọc `tenant_id` trên mọi khách của database để
        // tìm khách có việc, rồi mỗi khách chạy qua ngữ cảnh khách của nó.
        let sweep = job.all_tenants("customers sweep: find the tenants with scheduled work");
        let read = sweep.read();
        let rows: Vec<TenantKey> = match self.kind {
            RELEASE_EXPIRED_HOLDS => read
                .find::<point_hold::Model>()
                .filter(point_hold::Model::STATUS.eq(crate::loyalty::tender::HELD.to_owned()))
                .filter(point_hold::Model::EXPIRES_AT.lte(now()))
                .select((point_hold::Model::TENANT_ID,))
                .limit(1000)
                .all()
                .await?
                .into_iter()
                .map(|(tenant,)| tenant)
                .collect(),
            STORED_VALUE_SWEEP => {
                if !self.service.config.stored_value_enabled {
                    return Ok(Vec::new());
                }
                read.find::<gift_card::Model>()
                    .select((gift_card::Model::TENANT_ID,))
                    .group_by(gift_card::Model::TENANT_ID)
                    .all()
                    .await?
                    .into_iter()
                    .map(|(tenant,)| tenant)
                    .collect()
            }
            SEND_WISHLIST_ALERTS => {
                let mut tenants: Vec<TenantKey> = read
                    .find::<wishlist_alert_queue::Model>()
                    .select((wishlist_alert_queue::Model::TENANT_ID,))
                    .group_by(wishlist_alert_queue::Model::TENANT_ID)
                    .all()
                    .await?
                    .into_iter()
                    .map(|(tenant,)| tenant)
                    .collect();
                tenants.extend(
                    read.find::<wishlist_alert_batch::Model>()
                        .filter(wishlist_alert_batch::Model::STATUS.eq("pending".to_owned()))
                        .select((wishlist_alert_batch::Model::TENANT_ID,))
                        .group_by(wishlist_alert_batch::Model::TENANT_ID)
                        .all()
                        .await?
                        .into_iter()
                        .map(|(tenant,)| tenant),
                );
                tenants
            }
            BIRTHDAY_VOUCHERS => read
                .find::<voucher_program::Model>()
                .filter(
                    voucher_program::Model::KIND.eq(crate::loyalty::vouchers::BIRTHDAY.to_owned()),
                )
                .filter(voucher_program::Model::ACTIVE.eq(true))
                .select((voucher_program::Model::TENANT_ID,))
                .all()
                .await?
                .into_iter()
                .map(|(tenant,)| tenant)
                .collect(),
            // Điểm và hạng: khách có chương trình điểm.
            _ => read
                .find::<loyalty_rule::Model>()
                .select((loyalty_rule::Model::TENANT_ID,))
                .all()
                .await?
                .into_iter()
                .map(|(tenant,)| tenant)
                .collect(),
        };
        Ok(rows
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|tenant| TenantId::from_uuid(tenant.as_uuid()))
            .collect())
    }

    async fn run_for(&self, tenant: &TenantContext) -> Result<u64, Error> {
        match self.kind {
            EXPIRE_POINTS => self.service.expire_lots(tenant, now()).await,
            RELEASE_EXPIRED_HOLDS => self.service.release_expired_holds(tenant).await,
            EVALUATE_TIERS => self.service.evaluate_tiers(tenant).await,
            STORED_VALUE_SWEEP => self.service.stored_value_sweep(tenant).await,
            SEND_WISHLIST_ALERTS => self.service.send_wishlist_alerts(tenant).await,
            _ => self.service.birthday_vouchers(tenant).await,
        }
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for Sweep {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        if let Some(tenant) = &job.tenant {
            self.run_for(tenant).await?;
            return Ok(());
        }
        for id in self.tenants(job).await? {
            let tenant = self.service.databases.tenant(id).await?;
            match self.run_for(&tenant).await {
                Ok(done) if done > 0 => {
                    tracing::info!(tenant_id = %id.as_uuid(), job = self.kind, done, "customers sweep");
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(tenant_id = %id.as_uuid(), job = self.kind, error = %error, "customers sweep failed for a tenant");
                }
            }
        }
        Ok(())
    }
}
