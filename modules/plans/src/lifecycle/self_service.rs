//! Khách tự đổi gói, huỷ, tiếp tục thuê bao (tách khỏi `lifecycle.rs` theo trách nhiệm; chỉ di chuyển code).

use super::proration::PriceChange;
use super::*;
use crate::service::{plan_has_prices, price_required};

impl PlansService {
    // ---- Khách tự đổi / huỷ / tiếp tục --------------------------------------------------------

    /// Khách đổi gói: nâng (giá mới cho cả kỳ đang chạy không thấp hơn, xem `proration.rs`) có hiệu lực
    /// ngay, kèm kỳ tỉ lệ cho phần còn lại của kỳ; hạ thì hẹn tới hết kỳ (không hoàn tiền).
    pub(crate) async fn change(
        &self,
        actor: Actor,
        tenant: TenantId,
        input: ChangeInput,
    ) -> Result<(), Error> {
        let at = now();
        let transaction =
            self.every(&crate::cross_tenant::SUBSCRIPTION_CHANGE)?.begin_write().await?;
        let sub =
            lock_subscription(&transaction, tenant).await?.ok_or_else(subscription_not_found)?;
        crate::store::refuse_store_billed(&transaction, &sub).await?;
        let chosen = plan_of(&transaction, input.plan_id).await?;
        if chosen.kind != "base" || chosen.status != "active" {
            return Err(plan_not_active(&chosen.code));
        }
        let new_price = match input.price_id {
            Some(id) => Some(
                price_of(&transaction, Some(id))
                    .await?
                    .filter(|row| row.plan_id == chosen.id && row.active && row.kind == "recurring")
                    .ok_or_else(|| price_not_found(id))?,
            ),
            None if plan_has_prices(&transaction, chosen.id).await? => {
                return Err(price_required());
            }
            None => None,
        };
        let old_price = price_of(&transaction, sub.price_id).await?;
        // Không đổi tiền tệ giữa chừng: tiền bù và lần gia hạn sau đều cộng trừ trên cùng một đồng tiền.
        if let (Some(old), Some(new)) = (&old_price, &new_price)
            && old.amount_currency != new.amount_currency
        {
            return Err(currency_mismatch(&new.amount_currency, &old.amount_currency));
        }
        let before = SubscriptionSnapshot::of(&sub);
        // So hai giá trên chính kỳ đang chạy (lịch thật) — cùng thước đo với tiền bù bên dưới.
        let change = PriceChange::measure(
            old_price.as_ref(),
            new_price.as_ref(),
            sub.current_period_start,
            sub.current_period_end,
        )?;
        let upgrade = change.is_upgrade();
        let email = input
            .billing_email
            .map(|email| email.trim().to_owned())
            .filter(|email| !email.is_empty());
        let new_price_id = new_price.as_ref().map(|row| row.id);
        // Gọi lại cùng lệnh (mất phản hồi): đã đúng như lệnh muốn thì không ghi gì, không event, không kỳ tỉ lệ.
        let target_reached = if upgrade {
            sub.plan_id == chosen.id
                && sub.price_id == new_price_id
                && sub.scheduled_plan_id.is_none()
                && sub.scheduled_price_id.is_none()
        } else {
            sub.scheduled_plan_id == Some(chosen.id) && sub.scheduled_price_id == new_price_id
        };
        let email_kept =
            email.as_ref().is_none_or(|email| sub.billing_email.as_ref() == Some(email));
        // Trước cả kiểm trạng thái: lệnh đã thành công rồi thuê bao sang `past_due` (kỳ tỉ lệ đến hạn) thì gọi lại vẫn
        // trả bản hiện có, không 409.
        if target_reached && email_kept {
            transaction.rollback().await?;
            return Ok(());
        }
        if !["trialing", "active"].contains(&sub.status.as_str()) {
            return Err(invalid_transition(&sub.status));
        }
        let mut row = transaction.update::<subscription::Model>();
        if upgrade {
            row = row
                .set(subscription::Model::PLAN_ID, chosen.id)
                .set(subscription::Model::PRICE_ID, new_price_id)
                .set(subscription::Model::SCHEDULED_PLAN_ID, None)
                .set(subscription::Model::SCHEDULED_PRICE_ID, None);
        } else {
            row = row
                .set(subscription::Model::SCHEDULED_PLAN_ID, Some(chosen.id))
                .set(subscription::Model::SCHEDULED_PRICE_ID, new_price_id);
        }
        if let Some(email) = email {
            row = row.set(subscription::Model::BILLING_EMAIL, Some(email));
        }
        let after = saved_subscription(
            row.set(subscription::Model::UPDATED_AT, at)
                .filter(subscription::Model::ID.eq(sub.id))
                .filter(subscription::Model::TENANT_ID.eq(sub.tenant_id))
                .returning()
                .await?,
        )?;
        // Giá áp cho kỳ kế (nâng: giá mới ngay; hạ: giá hẹn) khác giá của kỳ gia hạn kế đã lập sẵn: lập lại kỳ đó.
        let voided =
            self.rebill_renewal(&transaction, &after, chosen.id, new_price.as_ref()).await?;
        // Nâng gói giữa kỳ đang tính tiền: kỳ tỉ lệ cho phần còn lại.
        if upgrade
            && sub.status == "active"
            && let Some(price) = &new_price
        {
            let amount = change.charge_at(at)?;
            if amount > 0 {
                let period = NewPeriod {
                    kind: "proration",
                    plan_id: chosen.id,
                    price_id: Some(price.id),
                    amount,
                    currency: &price.amount_currency,
                    start: at,
                    end: sub.current_period_end,
                    due: at,
                    reissued: false,
                };
                self.insert_period(&transaction, &after, period).await?;
            }
        }
        let event = events::SubscriptionPlanChanged {
            tenant_id: tenant.as_uuid(),
            before,
            after: SubscriptionSnapshot::of(&after),
            store: None,
            scheduled: Some(!upgrade),
        };
        self.record_event(&transaction, actor, tenant.as_uuid(), &event).await?;
        let event = events::EntitlementsChanged { tenant_id: tenant.as_uuid() };
        self.record_event(&transaction, actor, tenant.as_uuid(), &event).await?;
        transaction.commit().await?;
        self.cache.forget(tenant);
        if let Some(period) = voided {
            self.cancel_period_payments(period).await;
        }
        Ok(())
    }

    /// Huỷ thuê bao: `at_period_end` → hết kỳ mới huỷ (tiếp tục được tới lúc đó); không thì huỷ
    /// ngay (chỉ đọc, giữ dữ liệu `retention_days`). `by_tenant`: khách tự huỷ (thuê bao do cửa hàng thu thì từ chối);
    /// nhân sự nền tảng huỷ được cả thuê bao đó.
    pub(crate) async fn cancel(
        &self,
        actor: Actor,
        tenant: TenantId,
        at_period_end: bool,
        by_tenant: bool,
    ) -> Result<(), Error> {
        let at = now();
        let transaction =
            self.every(&crate::cross_tenant::SUBSCRIPTION_CHANGE)?.begin_write().await?;
        let sub =
            lock_subscription(&transaction, tenant).await?.ok_or_else(subscription_not_found)?;
        if by_tenant {
            crate::store::refuse_store_billed(&transaction, &sub).await?;
        }
        if ["canceled", "deleted"].contains(&sub.status.as_str()) {
            return Err(invalid_transition(&sub.status));
        }
        let mut voided = Vec::new();
        if at_period_end {
            if !["trialing", "active", "past_due"].contains(&sub.status.as_str()) {
                return Err(invalid_transition(&sub.status));
            }
            // Kỳ gia hạn kế đã lập sẵn: không gia hạn nữa thì huỷ nó (không nhắc trả, link thôi thu); đã trả thì từ chối
            // — huỷ cuối kỳ sẽ bỏ mất kỳ đã trả. Kỳ đang chạy đã hết (quá hạn vì nợ chính kỳ gia hạn): giữ, đó là nợ.
            if sub.current_period_end > at
                && !sub.cancel_at_period_end
                && let Some(found) = super::renewals::next_renewal(&transaction, &sub).await?
            {
                if found.status != "open" {
                    return Err(super::renewals::renewal_already_paid(sub.current_period_end));
                }
                self.void_renewal(&transaction, &sub, &found).await?;
                voided.push(found.id);
            }
            set_cancel_at_period_end(&transaction, &sub, true, at).await?;
        } else {
            voided = self.void_open_periods(&transaction, &sub).await?;
            let plan = plan_of(&transaction, sub.plan_id).await?;
            let delete_after = at + Duration::from_hours(24 * (i64::from(plan.retention_days)));
            self.move_to(&transaction, sub, "canceled", at, |row| {
                row.set(subscription::Model::CANCELED_AT, Some(at))
                    .set(subscription::Model::DELETE_AFTER, Some(delete_after))
            })
            .await?;
        }
        let _ = actor;
        transaction.commit().await?;
        self.cache.forget(tenant);
        for period in voided {
            self.cancel_period_payments(period).await;
        }
        if !at_period_end {
            self.offer_export(tenant).await;
        }
        Ok(())
    }

    /// Tiếp tục: bỏ hẹn huỷ cuối kỳ; thuê bao đã huỷ (chưa tới hạn xoá) thì đăng ký lại, kỳ mới bắt
    /// đầu từ bây giờ.
    pub(crate) async fn resume(&self, tenant: TenantId) -> Result<(), Error> {
        let at = now();
        let transaction =
            self.every(&crate::cross_tenant::SUBSCRIPTION_CHANGE)?.begin_write().await?;
        let sub =
            lock_subscription(&transaction, tenant).await?.ok_or_else(subscription_not_found)?;
        crate::store::refuse_store_billed(&transaction, &sub).await?;
        match sub.status.as_str() {
            "canceled" if sub.delete_after.is_none_or(|after| after > at) => {
                let price_id = super::billed_price(&transaction, sub.plan_id, sub.price_id).await?;
                let price = price_of(&transaction, price_id).await?;
                let end = period_end(at, price.as_ref())?;
                // Đăng ký lại gói có giá: chỉ đọc (tạm khoá) tới khi trả kỳ đầu — không có ân hạn mới. Có ân hạn thì
                // huỷ ngay (kỳ nợ bị huỷ) rồi tiếp tục, lặp lại mỗi `grace_days`, là dùng đủ quyền mãi không trả.
                let charged = price.as_ref().is_some_and(|row| row.amount_minor > 0);
                let to = if charged { "suspended" } else { "active" };
                let suspended_at = charged.then_some(at);
                let after = self
                    .move_to(&transaction, sub, to, at, |row| {
                        row.set(subscription::Model::PRICE_ID, price_id)
                            .set(subscription::Model::CURRENT_PERIOD_START, at)
                            .set(subscription::Model::CURRENT_PERIOD_END, end)
                            .set(subscription::Model::CANCELED_AT, None)
                            .set(subscription::Model::DELETE_AFTER, None)
                            .set(subscription::Model::CANCEL_AT_PERIOD_END, false)
                            .set(subscription::Model::SUSPENDED_AT, suspended_at)
                            .set(subscription::Model::GRACE_ENDS_AT, None)
                    })
                    .await?;
                // Đăng ký lại có giá: kỳ đầu phải trả.
                self.open_initial(&transaction, &after, price.as_ref()).await?;
            }
            "trialing" | "active" | "past_due" if sub.cancel_at_period_end => {
                set_cancel_at_period_end(&transaction, &sub, false, at).await?;
            }
            status => return Err(invalid_transition(status)),
        }
        transaction.commit().await?;
        self.cache.forget(tenant);
        Ok(())
    }
}

/// Giá đích khác tiền tệ với giá đang dùng.
pub(crate) fn currency_mismatch(wanted: &str, current: &str) -> Error {
    Error::conflict(
        "plans.currency_mismatch",
        "This price is in {wanted} but the subscription is billed in {current}: pick a price in {current}.",
    )
    .with_param("wanted", wanted.to_owned())
    .with_param("current", current.to_owned())
}

/// Đặt cờ huỷ cuối kỳ của thuê bao `sub` (chỉ hai cột `cancel_at_period_end`, `updated_at`).
async fn set_cancel_at_period_end(
    transaction: &AllTenantsTx,
    sub: &subscription::Model,
    value: bool,
    at: Timestamp,
) -> Result<(), Error> {
    transaction
        .update::<subscription::Model>()
        .set(subscription::Model::CANCEL_AT_PERIOD_END, value)
        .set(subscription::Model::UPDATED_AT, at)
        .filter(subscription::Model::ID.eq(sub.id))
        .filter(subscription::Model::TENANT_ID.eq(sub.tenant_id))
        .exec()
        .await?;
    Ok(())
}
