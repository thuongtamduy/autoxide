//! Khách tự đổi gói, huỷ, tiếp tục thuê bao (tách khỏi `lifecycle.rs` theo trách nhiệm; chỉ di chuyển code).

use super::proration::PriceChange;
use super::*;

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
        let transaction = self.every("change the plan of a tenant").begin_write().await?;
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
            None => None,
        };
        let sub =
            lock_subscription(&transaction, tenant).await?.ok_or_else(subscription_not_found)?;
        let old_price = price_of(&transaction, sub.price_id).await?;
        // Không đổi tiền tệ giữa chừng: tiền bù và lần gia hạn sau đều cộng trừ trên cùng một đồng tiền.
        if let (Some(old), Some(new)) = (&old_price, &new_price)
            && old.amount_currency != new.amount_currency
        {
            return Err(currency_mismatch(&new.amount_currency, &old.amount_currency));
        }
        let before = subscription_json(&sub);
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
        let addons_kept = match &input.addons {
            None => true,
            Some(wanted) => {
                let mut current: Vec<(Uuid, i32)> = transaction
                    .find::<addon::Model>()
                    .filter(addon::Model::TENANT_ID.eq(key(tenant)))
                    .all()
                    .await?
                    .into_iter()
                    .map(|row| (row.plan_id, row.quantity))
                    .collect();
                let mut wanted = wanted.clone();
                current.sort_unstable();
                wanted.sort_unstable();
                current == wanted
            }
        };
        // Trước cả kiểm trạng thái: lệnh đã thành công rồi thuê bao sang `past_due` (kỳ tỉ lệ đến hạn) thì gọi lại vẫn
        // trả bản hiện có, không 409.
        if target_reached && email_kept && addons_kept {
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
        // Giá áp cho kỳ kế đổi (nâng: giá mới ngay; hạ: giá hẹn) mà kỳ gia hạn kế đã lập theo giá cũ: lập lại.
        let next_before = (
            sub.scheduled_plan_id.unwrap_or(sub.plan_id),
            if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id },
        );
        let voided = if next_before == (chosen.id, new_price_id) {
            None
        } else {
            self.rebill_renewal(&transaction, &after, chosen.id, new_price.as_ref(), at).await?
        };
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
                    reissued: None,
                };
                self.insert_period(&transaction, &after, period).await?;
            }
        }
        if let Some(addons) = input.addons {
            transaction
                .delete::<addon::Model>()
                .filter(addon::Model::TENANT_ID.eq(key(tenant)))
                .exec()
                .await?;
            for (plan_id, quantity) in addons {
                let extra = plan_of(&transaction, plan_id).await?;
                if extra.kind != "addon"
                    || extra.status != "active"
                    || !(1..=1000).contains(&quantity)
                {
                    return Err(Error::new(ErrorKind::Validation, "plans.addon_not_allowed", "`{code}` is not the right kind of plan here: a subscription has one base plan and any number of add-ons.").with_param("code", extra.code));
                }
                transaction
                    .insert(addon::Model {
                        tenant_id: key(tenant),
                        plan_id,
                        quantity,
                        created_at: at,
                    })
                    .exec()
                    .await?;
            }
        }
        let event = events::SubscriptionPlanChanged(
            json!({ "tenant_id": tenant, "before": before, "after": subscription_json(&after), "scheduled": !upgrade }),
        );
        self.record_event(&transaction, actor, tenant.as_uuid(), &event).await?;
        let event = events::EntitlementsChanged(json!({ "tenant_id": tenant }));
        self.record_event(&transaction, actor, tenant.as_uuid(), &event).await?;
        transaction.commit().await?;
        self.cache.forget(tenant);
        if let Some(period) = voided {
            self.cancel_period_payments(period).await;
        }
        Ok(())
    }

    /// Huỷ thuê bao: `at_period_end` → hết kỳ mới huỷ (tiếp tục được tới lúc đó); không thì huỷ
    /// ngay (chỉ đọc, giữ dữ liệu `retention_days`).
    pub(crate) async fn cancel(
        &self,
        actor: Actor,
        tenant: TenantId,
        at_period_end: bool,
    ) -> Result<(), Error> {
        let at = now();
        let transaction = self.every("cancel the subscription of a tenant").begin_write().await?;
        let sub =
            lock_subscription(&transaction, tenant).await?.ok_or_else(subscription_not_found)?;
        if ["canceled", "deleted"].contains(&sub.status.as_str()) {
            return Err(invalid_transition(&sub.status));
        }
        if at_period_end {
            if !["trialing", "active", "past_due"].contains(&sub.status.as_str()) {
                return Err(invalid_transition(&sub.status));
            }
            set_cancel_at_period_end(&transaction, &sub, true, at).await?;
        } else {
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
        if !at_period_end {
            self.offer_export(tenant).await;
        }
        Ok(())
    }

    /// Tiếp tục: bỏ hẹn huỷ cuối kỳ; thuê bao đã huỷ (chưa tới hạn xoá) thì đăng ký lại, kỳ mới bắt
    /// đầu từ bây giờ.
    pub(crate) async fn resume(&self, tenant: TenantId) -> Result<(), Error> {
        let at = now();
        let transaction = self.every("resume the subscription of a tenant").begin_write().await?;
        let sub =
            lock_subscription(&transaction, tenant).await?.ok_or_else(subscription_not_found)?;
        match sub.status.as_str() {
            "canceled" if sub.delete_after.is_none_or(|after| after > at) => {
                let price = price_of(&transaction, sub.price_id).await?;
                let end = period_end(at, price.as_ref())?;
                let after = self
                    .move_to(&transaction, sub, "active", at, |row| {
                        row.set(subscription::Model::CURRENT_PERIOD_START, at)
                            .set(subscription::Model::CURRENT_PERIOD_END, end)
                            .set(subscription::Model::CANCELED_AT, None)
                            .set(subscription::Model::DELETE_AFTER, None)
                            .set(subscription::Model::CANCEL_AT_PERIOD_END, false)
                            .set(subscription::Model::SUSPENDED_AT, None)
                            .set(subscription::Model::GRACE_ENDS_AT, None)
                    })
                    .await?;
                // Đăng ký lại có giá: kỳ đầu phải trả.
                if let Some(price) = price.filter(|row| row.amount_minor > 0) {
                    let period = NewPeriod {
                        kind: "initial",
                        plan_id: after.plan_id,
                        price_id: Some(price.id),
                        amount: price.amount_minor,
                        currency: &price.amount_currency,
                        start: at,
                        end,
                        due: at,
                        reissued: None,
                    };
                    self.insert_period(&transaction, &after, period).await?;
                }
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
fn currency_mismatch(wanted: &str, current: &str) -> Error {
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
