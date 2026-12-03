//! Hạng thành viên (bước 47 mục 3): hạng cao nhất mà chi tiêu 12 tháng trượt (tiền hàng của đơn hoàn
//! tất trong 365 ngày, trừ hoàn) đạt ngưỡng. Xét lại ngay khi tổng chi đổi (trong transaction của
//! thay đổi) và hằng ngày (đơn cũ rơi khỏi cửa sổ 12 tháng). Đổi hạng phát `customers.tier_changed`
//! và đánh giá lại nhóm (quy tắc `tier_in`).

use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use serde_json::json;
use uuid::Uuid;

use super::current_tiers;
use crate::entity::{order_fact, profile};
use crate::events::{Change, TierChanged};
use crate::profiles::subject;
use crate::service::{CustomersService, now};

impl CustomersService {
    /// Chi tiêu 12 tháng trượt của hồ sơ theo tiền tệ `currency`.
    async fn spent_last_year(
        &self,
        transaction: &TenantTx,
        profile_id: Uuid,
        currency: &str,
    ) -> Result<i64, Error> {
        let rows: Vec<(i64, i64)> = transaction
            .find::<order_fact::Model>()
            .filter(order_fact::Model::PROFILE_ID.eq(profile_id))
            .filter(order_fact::Model::STATUS.eq("completed".to_owned()))
            .filter(order_fact::Model::CURRENCY.eq(currency.to_owned()))
            .filter(
                order_fact::Model::COMPLETED_AT.gte(Some(now() - Duration::from_hours(24 * 365))),
            )
            .select((order_fact::Model::NET_MINOR, order_fact::Model::REFUNDED_MINOR))
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|(net, refunded)| (net - refunded).max(0))
            .fold(0_i64, i64::saturating_add))
    }

    /// Xét lại hạng của hồ sơ; trả `true` khi hạng đổi.
    pub(crate) async fn evaluate_tier(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        profile_id: Uuid,
    ) -> Result<bool, Error> {
        let tiers = current_tiers(transaction, now()).await?;
        let Some(row) = transaction
            .find::<profile::Model>()
            .filter(profile::Model::ID.eq(profile_id))
            .one()
            .await?
        else {
            return Ok(false);
        };
        let mut chosen = None;
        for tier in &tiers {
            let spent = self.spent_last_year(transaction, profile_id, &tier.currency).await?;
            if spent >= tier.threshold_minor {
                chosen = Some(tier.code.clone());
                break;
            }
        }
        if chosen == row.tier_code {
            return Ok(false);
        }
        transaction
            .update::<profile::Model>()
            .set(profile::Model::TIER_CODE, chosen.clone())
            .set(profile::Model::UPDATED_AT, now())
            .filter(profile::Model::ID.eq(profile_id))
            .exec()
            .await?;
        self.outbox
            .record(
                transaction,
                tenant,
                Actor::system(),
                Some(subject(profile_id)),
                &TierChanged(Change {
                    before: Some(json!({
                        "profile_id": profile_id, "org_id": row.org_id, "tier": row.tier_code,
                    })),
                    after: Some(json!({
                        "profile_id": profile_id, "org_id": row.org_id, "tier": chosen,
                    })),
                }),
            )
            .await?;
        Ok(true)
    }

    /// Xét lại hạng mọi hồ sơ có hạng hay có đơn trong 13 tháng (job hằng ngày).
    pub(crate) async fn evaluate_tiers(&self, tenant: &TenantContext) -> Result<u64, Error> {
        let db = tenant.db();
        let ids: Vec<Uuid> = db
            .read()
            .find::<profile::Model>()
            .filter(Cond::any().with(profile::Model::TIER_CODE.is_not_null()).with(
                profile::Model::LAST_ORDER_AT.gte(Some(now() - Duration::from_hours(24 * 400))),
            ))
            .select((profile::Model::ID,))
            .all()
            .await?
            .into_iter()
            .map(|(value,)| value)
            .collect();
        let mut changed = 0;
        for id in ids {
            let transaction = db.begin_write().await?;
            if self.evaluate_tier(&transaction, tenant, id).await? {
                self.schedule_evaluation(&transaction, tenant, id).await?;
                changed += 1;
            }
            transaction.commit().await?;
        }
        Ok(changed)
    }
}
