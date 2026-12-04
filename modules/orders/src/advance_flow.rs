//! Luồng trả trước một phần (phép tính ở [`crate::advance`]): công bố trên giỏ, lập kế hoạch lúc
//! đặt, khoản trả trước thành công → `partially_paid`, hàng về đủ → yêu cầu phần còn lại (link thanh
//! toán qua `ledger`, hạn `balance_due_hours`), người mua mở lại link hết hạn, phần còn lại thành công →
//! `paid`. Quá hạn và huỷ có giữ lại ở `advance_cancel.rs`.

use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::money::Money;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use serde_json::json;
use uuid::Uuid;

use crate::advance::{
    self, ADVANCE_PAID, AWAITING_ADVANCE, BALANCE_PAID, BALANCE_REQUESTED, PAYMENT_LINK,
    PURPOSE_BALANCE, Split, SplitLine, Terms,
};
use crate::entity::advance_plan::Model as AdvancePlan;
use crate::entity::line::Model as Line;
use crate::entity::order::Model as Order;
use crate::entity::payment::Model as Payment;
use crate::errors;
use crate::events::{PreorderBalanceRequested, PreorderBalanceRequestedSnapshot};
use crate::payments;
use crate::policy::PREORDER_ADVANCE;
use crate::pricing::Quote;
use crate::service::{OrdersService, now};

/// Kế hoạch trả trước của một giỏ / lượt đặt.
#[derive(Debug, Clone)]
pub(crate) struct Planned {
    pub terms: Terms,
    pub split: Split,
    /// Mốc chốt của từng dòng của báo giá (cùng thứ tự).
    pub commit_at: Vec<Option<Timestamp>>,
}

fn split_lines(quote: &Quote) -> Vec<SplitLine> {
    quote
        .lines
        .iter()
        .map(|line| {
            let preorder = line.gift_of.is_none()
                && line.variant.as_ref().is_some_and(|variant| {
                    variant.sale_mode == autoxide_catalog::api::SaleMode::Preorder
                });
            let gross = if line.problem.is_none() {
                line.gross
            } else {
                Money::zero(quote.total.currency())
            };
            SplitLine { gross, preorder }
        })
        .collect()
}

impl OrdersService {
    /// Điều kiện trả trước của nút `org` (`None`: hàng đặt trước trả đủ lúc đặt).
    pub(crate) async fn advance_terms(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<Option<Terms>, Error> {
        let value = self.setting(tenant, org, &PREORDER_ADVANCE).await?;
        Ok(value.filter(|value| !value.is_null()).and_then(|value| Terms::parse(&value).ok()))
    }

    /// Kế hoạch trả trước cho báo giá `quote` ở nút `org`; `None` khi không áp dụng.
    pub(crate) async fn plan_for(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        quote: &Quote,
    ) -> Result<Option<Planned>, Error> {
        if !quote.has_preorder() {
            return Ok(None);
        }
        let Some(terms) = self.advance_terms(tenant, org).await? else { return Ok(None) };
        if let Some(currency) = terms.currency()
            && currency != quote.total.currency()
        {
            // Lỗi cấu hình của cửa hàng mà người mua không sửa được: để người vận hành thấy trong log.
            // `split` trả `orders.advance_currency_mismatch`.
            tracing::warn!(
                org_id = %org,
                terms_currency = currency.code(),
                order_currency = quote.total.currency().code(),
                "pre-order advance terms are in another currency than the cart; pre-orders cannot be placed"
            );
        }
        let Some(split) = advance::split(&split_lines(quote), quote.total, &terms)? else {
            return Ok(None);
        };
        let lines = split_lines(quote);
        let commit_at = quote
            .lines
            .iter()
            .zip(&lines)
            .map(|(quoted, line)| {
                let variant = quoted.variant.as_ref().filter(|_| line.preorder)?;
                terms.commit_at(variant.preorder_ends_at, variant.preorder_available_on)
            })
            .collect();
        Ok(Some(Planned { terms, split, commit_at }))
    }

    /// Kế hoạch trả trước của đơn, nếu có.
    pub(crate) async fn advance_plan<H: Handle<Access = InTenant>>(
        &self,
        handle: &H,
        order_id: Uuid,
    ) -> Result<Option<AdvancePlan>, Error> {
        handle.find::<AdvancePlan>().filter(AdvancePlan::ORDER_ID.eq(order_id)).one().await
    }

    /// Hàng đặt trước của đơn đã về đủ (mọi dòng đặt trước còn hiệu lực đã chia hàng): kế hoạch
    /// `advance_paid` → `balance_requested`, tạo khoản phần còn lại và mở link thanh toán. Gọi lại
    /// không tạo thêm.
    pub(crate) async fn request_balance(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
    ) -> Result<(), Error> {
        let db = tenant.db();
        let Some(plan) = self.advance_plan(&db.read(), order_id).await? else {
            return Ok(());
        };
        if plan.status != ADVANCE_PAID {
            return Ok(());
        }
        let lines = db
            .read()
            .find::<Line>()
            .filter(Line::ORDER_ID.eq(order_id))
            .filter(Line::SALE_MODE.eq("preorder".to_owned()))
            .all()
            .await?;
        let ready = lines
            .iter()
            .all(|line| line.allocated_quantity >= line.quantity - line.cancelled_quantity);
        if !ready {
            return Ok(());
        }
        let terms: Terms = serde_json::from_str(&plan.terms).map_err(Error::internal)?;
        let outbox = &self.outbox;
        let opened = db
            .write_with_retry(move || {
                let terms = terms.clone();
                async move {
                    let transaction = db.begin_write().await?;
                    let current = crate::lifecycle::lock(&transaction, order_id).await?;
                    let at = now();
                    let due = at + Duration::from_hours(terms.balance_due_hours);
                    let moved = transaction
                        .update::<AdvancePlan>()
                        .set(AdvancePlan::STATUS, BALANCE_REQUESTED.to_owned())
                        .set(AdvancePlan::BALANCE_ATTEMPT, 1)
                        .set(AdvancePlan::BALANCE_REQUESTED_AT, Some(at))
                        .set(AdvancePlan::BALANCE_DUE_AT, Some(due))
                        .set(AdvancePlan::UPDATED_AT, at)
                        .filter(AdvancePlan::ORDER_ID.eq(order_id))
                        .filter(AdvancePlan::STATUS.eq(ADVANCE_PAID.to_owned()))
                        .exec()
                        .await?;
                    if moved == 0 {
                        return Ok(false);
                    }
                    let balance = current.total_minor - current.paid_minor + current.refunded_minor;
                    transaction
                        .insert(balance_row(
                            tenant,
                            &current,
                            balance.max(0),
                            1,
                            &current.payment_method,
                        ))
                        .exec()
                        .await?;
                    let event = PreorderBalanceRequested(Change::created(
                        PreorderBalanceRequestedSnapshot {
                            order_id,
                            tenant_id: current.tenant_id.as_uuid(),
                            org_id: current.org_id,
                            buyer_user_id: current.buyer_user_id,
                            amount: Money::from_columns(balance.max(0), &current.currency)?,
                            due_at: due,
                        },
                    ));
                    outbox
                        .record(
                            &transaction,
                            tenant,
                            Actor::system(),
                            Some(format!("orders.order:{order_id}")),
                            &event,
                        )
                        .await?;
                    transaction.commit().await?;
                    Ok(true)
                }
            })
            .await?;
        if opened {
            self.start_payment(tenant, order_id, None).await?;
        }
        Ok(())
    }

    /// `POST /me/orders/{id}/payments` (người mua) / `POST /{id}/payment-link` (nhân viên): mở lại
    /// link trả phần còn lại khi lần trước đã hết hạn và chưa quá hạn trả. Link cũ còn hạn thì trả
    /// lại đúng link đó. Trả khoản đang chờ.
    pub(crate) async fn reopen_balance(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        return_url: Option<String>,
    ) -> Result<Payment, Error> {
        let db = tenant.db();
        let plan = self
            .advance_plan(&db.read(), order_id)
            .await?
            .filter(|plan| plan.status == BALANCE_REQUESTED)
            .ok_or_else(errors::balance_not_requested)?;
        let at = now();
        if plan.balance_due_at.is_some_and(|due| due <= at) {
            return Err(errors::balance_overdue());
        }
        let latest = self.latest_balance(&db.read(), order_id).await?;
        let reusable = latest.as_ref().filter(|row| {
            row.status == payments::PENDING && row.expires_at.is_none_or(|expires| expires > at)
        });
        if reusable.is_none() {
            let attempt = plan.balance_attempt;
            let previous = latest.as_ref().map(|row| row.method.clone());
            db.write_with_retry(|| async {
                let transaction = db.begin_write().await?;
                let current = crate::lifecycle::lock(&transaction, order_id).await?;
                // Khoá dòng kế hoạch bằng `UPDATE … WHERE balance_attempt = <cũ>`: hai lần bấm cùng
                // lúc chỉ một lần mở link mới.
                let moved = transaction
                    .update::<AdvancePlan>()
                    .set(AdvancePlan::BALANCE_ATTEMPT, attempt + 1)
                    .set(AdvancePlan::UPDATED_AT, at)
                    .filter(AdvancePlan::ORDER_ID.eq(order_id))
                    .filter(AdvancePlan::BALANCE_ATTEMPT.eq(attempt))
                    .exec()
                    .await?;
                if moved == 0 {
                    return Ok(());
                }
                // Link cũ đã bị thay: `superseded` — đối tác vẫn thu nó muộn thì hoàn, không tính
                // vào đơn (cùng đường với lần thử lại của tiền đơn, UT-6).
                transaction
                    .update::<Payment>()
                    .set(Payment::STATUS, crate::payment_attempts::SUPERSEDED.to_owned())
                    .set(Payment::UPDATED_AT, at)
                    .filter(Payment::ORDER_ID.eq(order_id))
                    .filter(Payment::PURPOSE.eq(PURPOSE_BALANCE.to_owned()))
                    .filter(Payment::STATUS.eq(payments::PENDING.to_owned()))
                    .exec()
                    .await?;
                let balance = current.total_minor - current.paid_minor + current.refunded_minor;
                let method = previous.clone().unwrap_or_else(|| current.payment_method.clone());
                transaction
                    .insert(balance_row(tenant, &current, balance.max(0), attempt + 1, &method))
                    .exec()
                    .await?;
                transaction.commit().await?;
                Ok(())
            })
            .await?;
        }
        self.start_payment(tenant, order_id, return_url).await?;
        self.latest_balance(&db.read(), order_id).await?.ok_or_else(errors::balance_not_requested)
    }

    async fn latest_balance<H: Handle<Access = InTenant>>(
        &self,
        handle: &H,
        order_id: Uuid,
    ) -> Result<Option<Payment>, Error> {
        handle
            .find::<Payment>()
            .filter(Payment::ORDER_ID.eq(order_id))
            .filter(Payment::PURPOSE.eq(PURPOSE_BALANCE.to_owned()))
            .order_desc(Payment::ID)
            .one()
            .await
    }

    /// Người mua mở lại link trả phần còn lại của đơn của mình.
    pub(crate) async fn buyer_reopen_balance(
        &self,
        tenant: &TenantContext,
        buyer: Uuid,
        order_id: Uuid,
    ) -> Result<Payment, Error> {
        let row = self.order(tenant, order_id).await?;
        if row.buyer_user_id != Some(buyer) {
            return Err(errors::order_not_found());
        }
        self.reopen_balance(tenant, order_id, None).await
    }
}

/// Khoản `pending` của phần còn lại, lần thử `attempt`.
fn balance_row(
    tenant: &TenantContext,
    order: &Order,
    amount: i64,
    attempt: i32,
    method: &str,
) -> Payment {
    let at = now();
    // Phần còn lại không thu bằng COD (người mua đã chọn trả online lúc đặt).
    let method = if method == "cod" { "gateway" } else { method };
    Payment {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        order_id: order.id,
        purpose: PURPOSE_BALANCE.to_owned(),
        method: method.to_owned(),
        gateway: None,
        ledger_payment_id: None,
        external_id: None,
        reference: payments::reference(
            order.id,
            PURPOSE_BALANCE,
            u32::try_from(attempt).unwrap_or(1),
        ),
        amount_minor: amount,
        currency: order.currency.clone(),
        tendered_minor: None,
        status: payments::PENDING.to_owned(),
        action: None,
        expires_at: None,
        succeeded_at: None,
        installment: None,
        created_at: at,
        updated_at: at,
    }
}

/// Dòng `orders_advance_plans` của đơn mới.
pub(crate) fn plan_row(
    tenant: &TenantContext,
    order_id: Uuid,
    planned: &Planned,
) -> Result<AdvancePlan, Error> {
    let terms = serde_json::to_string(&planned.terms).map_err(Error::internal)?;
    let at = now();
    Ok(AdvancePlan {
        tenant_id: TenantKey::new(tenant.id()),
        order_id,
        currency: planned.split.upfront.currency().code().to_owned(),
        advance_minor: planned.split.advance.minor(),
        upfront_minor: planned.split.upfront.minor(),
        balance_minor: planned.split.balance.minor(),
        balance_method: PAYMENT_LINK.to_owned(),
        terms_sha256: sha256(&terms),
        terms,
        status: AWAITING_ADVANCE.to_owned(),
        balance_attempt: 0,
        balance_requested_at: None,
        balance_due_at: None,
        created_at: at,
        updated_at: at,
    })
}

/// Trạng thái kế hoạch sau khi khoản `purpose` thu xong; `None`: không đổi.
pub(crate) fn status_after_payment(purpose: &str) -> Option<&'static str> {
    match purpose {
        advance::PURPOSE_ADVANCE => Some(ADVANCE_PAID),
        PURPOSE_BALANCE => Some(BALANCE_PAID),
        _ => None,
    }
}

/// Hàng đặt trước của đơn có kế hoạch chưa trả đủ thì chưa giao được.
pub(crate) fn preorder_blocked(plan: Option<&AdvancePlan>) -> bool {
    plan.is_some_and(|plan| plan.status != BALANCE_PAID && plan.status != advance::CANCELLED)
}
