//! Huỷ và quá hạn của đơn trả trước một phần: phần giữ lại khi người mua huỷ sau mốc chốt
//! (theo điều kiện đã chụp lúc đặt, mặc định 0 — luôn hoàn đủ), bút toán giữ lại, job
//! `orders.expire_preorder_balances` (quá hạn trả phần còn lại → huỷ hàng đặt trước theo
//! `overdue_action`). Người bán huỷ / ngừng bán / dời ngày quá giới hạn luôn hoàn đủ — các đường đó
//! không gọi phần giữ lại.

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_ledger::api::{AccountKey, LineAccount, NewEntry, NewLine};
use serde_json::json;
use uuid::Uuid;

use crate::advance::{self, BALANCE_OVERDUE, BALANCE_REQUESTED, Terms};
use crate::api::FundsFlow;
use crate::entity::advance_plan::Model as AdvancePlan;
use crate::entity::line::{self, Model as Line};
use crate::events::{PreorderBalanceOverdue, PreorderBalanceOverdueSnapshot};
use crate::preorders::LineCancel;
use crate::service::{OrdersService, now};

/// Tài khoản ghi phần giữ lại khi người mua huỷ.
pub(crate) const CANCELLATION_INCOME: &str = "orders.cancellation_income";

/// Phần giữ lại khi huỷ lúc `at`: mỗi dòng đặt trước đã qua mốc chốt giữ `retention` của phần trả
/// trước của dòng.
pub(crate) fn retention_of(
    terms: &Terms,
    currency: Currency,
    lines: &[line::Model],
    at: Timestamp,
) -> i64 {
    lines
        .iter()
        .filter(|line| line.preorder_commit_at.is_some_and(|commit| commit <= at))
        .map(|line| terms.retention(line.advance_minor.unwrap_or(0), currency))
        .sum()
}

impl OrdersService {
    /// Phần giữ lại nếu người mua huỷ đơn `id` lúc này (0 khi không có kế hoạch trả trước).
    pub(crate) async fn retention_now(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<i64, Error> {
        let read = tenant.db().read();
        let Some(plan) = self.advance_plan(&read, id).await? else { return Ok(0) };
        let terms: Terms = serde_json::from_str(&plan.terms).map_err(Error::internal)?;
        let lines = read
            .find::<Line>()
            .filter(Line::ORDER_ID.eq(id))
            .filter(Line::SALE_MODE.eq("preorder".to_owned()))
            .all()
            .await?;
        Ok(retention_of(&terms, Currency::parse(&plan.currency)?, &lines, now()))
    }

    /// Ghi phần giữ lại: Nợ `receivable.customer` / Có `orders.cancellation_income` (khoản đã thu
    /// thành thu nhập của người bán). Mã tham chiếu theo đơn: gọi lại không ghi hai lần. Chỉ khi
    /// người bán tự thu (thu hộ / chia tại cổng: `marketplace` ghi).
    pub(crate) async fn post_retention(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        keep: i64,
    ) -> Result<(), Error> {
        let Some(ledger) = &self.ledger else { return Ok(()) };
        if keep <= 0 {
            return Ok(());
        }
        let row = self.order(tenant, id).await?;
        let flow = FundsFlow::parse(&row.funds_flow).unwrap_or(FundsFlow::SelfCollect);
        if !matches!(flow, FundsFlow::SelfCollect | FundsFlow::ChannelCollect) {
            return Ok(());
        }
        let amount = Money::from_columns(keep, &row.currency)?;
        let book = OrgId::from_uuid(row.org_id);
        let receivable = crate::accounting::receivable_of(&row, book, amount.currency());
        let income = AccountKey::new(book, CANCELLATION_INCOME, amount.currency());
        let entry = NewEntry::new(
            book,
            "orders",
            "advance_retention",
            format!("orders:{id}:retention"),
            format!("Advance kept on cancelling order {}", row.number),
            vec![
                NewLine::debit(LineAccount::Key(receivable), amount),
                NewLine::credit(LineAccount::Key(income), amount),
            ],
        )
        .source_id(id.to_string());
        ledger.post(tenant, Actor::system(), entry).await.map(|_| ())
    }

    /// Job `orders.expire_preorder_balances`: kế hoạch `balance_requested` quá hạn trong `database`
    /// (mọi khách) → `balance_overdue`, event `orders.preorder_balance_overdue`, rồi huỷ hàng đặt
    /// trước theo `overdue_action` đã chụp. Trả số đơn đã xử lý.
    pub(crate) async fn expire_preorder_balances(
        &self,
        database: &AllTenants<'_>,
    ) -> Result<u64, Error> {
        // tenant-scope: job quá hạn phần còn lại của mọi khách; mỗi đơn xử lý qua khách của nó.
        let due: Vec<(TenantKey, Uuid)> = database
            .read()
            .find::<AdvancePlan>()
            .filter(AdvancePlan::STATUS.eq(BALANCE_REQUESTED.to_owned()))
            .filter(AdvancePlan::BALANCE_DUE_AT.lt(Some(now())))
            .select((AdvancePlan::TENANT_ID, AdvancePlan::ORDER_ID))
            .limit(crate::jobs::BATCH)
            .all()
            .await?;
        let mut handled = 0;
        for (tenant_id, id) in due {
            let tenant = self.databases.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await?;
            match self.balance_overdue(&tenant, id).await {
                Ok(()) => handled += 1,
                Err(error) => {
                    tracing::warn!(order_id = %id, code = error.code(), "overdue balance not handled");
                }
            }
        }
        Ok(handled)
    }

    async fn balance_overdue(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let (db, outbox) = (tenant.db(), &self.outbox);
        let at = now();
        let moved = db
            .write_with_retry(move || async move {
                let transaction = db.begin_write().await?;
                let current = crate::lifecycle::lock(&transaction, id).await?;
                let changed = transaction
                    .update::<AdvancePlan>()
                    .set(AdvancePlan::STATUS, BALANCE_OVERDUE.to_owned())
                    .set(AdvancePlan::UPDATED_AT, at)
                    .filter(AdvancePlan::ORDER_ID.eq(id))
                    .filter(AdvancePlan::STATUS.eq(BALANCE_REQUESTED.to_owned()))
                    .exec()
                    .await?;
                if changed == 0 {
                    return Ok(false);
                }
                let event =
                    PreorderBalanceOverdue(Change::created(PreorderBalanceOverdueSnapshot {
                        order_id: id,
                        tenant_id: current.tenant_id.as_uuid(),
                        org_id: current.org_id,
                        buyer_user_id: current.buyer_user_id,
                    }));
                outbox
                    .record(
                        &transaction,
                        tenant,
                        Actor::system(),
                        Some(format!("orders.order:{id}")),
                        &event,
                    )
                    .await?;
                transaction.commit().await?;
                Ok(true)
            })
            .await?;
        // Gọi lại sau khi đã chuyển `balance_overdue` (lần trước hỏng giữa chừng) vẫn huỷ tiếp.
        let plan = self.advance_plan(&db.read(), id).await?;
        let Some(plan) = plan.filter(|plan| moved || plan.status == BALANCE_OVERDUE) else {
            return Ok(());
        };
        let terms: Terms = serde_json::from_str(&plan.terms).map_err(Error::internal)?;
        let lines = db
            .read()
            .find::<Line>()
            .filter(Line::ORDER_ID.eq(id))
            .filter(Line::SALE_MODE.eq("preorder".to_owned()))
            .all()
            .await?;
        let keep = if terms.overdue_action == "cancel_full_refund" {
            0
        } else {
            retention_of(&terms, Currency::parse(&plan.currency)?, &lines, at)
        };
        let ids: Vec<Uuid> = lines.iter().map(|line| line.id).collect();
        self.cancel_preorder_lines(
            tenant,
            id,
            &ids,
            "balance_overdue",
            LineCancel { allocated_too: true, keep },
        )
        .await?;
        let transaction = db.begin_write().await?;
        transaction
            .update::<AdvancePlan>()
            .set(AdvancePlan::STATUS, advance::CANCELLED.to_owned())
            .set(AdvancePlan::UPDATED_AT, now())
            .filter(AdvancePlan::ORDER_ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await
    }
}
