//! Thanh toán tay, tiền về cho kỳ đã đóng, huỷ kỳ (tách khỏi `lifecycle.rs` theo trách nhiệm; chỉ di chuyển code).

use super::*;

/// Ai ghi nhận đã thu một kỳ: quyết lý do xuyên khách của lượt ghi (kỳ có thể của bất kỳ khách nào).
pub(crate) enum PaidBy {
    /// Nhân sự nền tảng ghi tay (đối soát chuyển khoản): lý do `plans.staff_billing`.
    Staff(Actor),
    /// Khoản thu qua `ledger` báo về: lý do `plans.payments`, người làm là hệ thống.
    Ledger,
}

impl PlansService {
    // ---- Thanh toán tay ------------------------------------------------------------------------

    /// Nhà vận hành ghi nhận đã thu kỳ `id` (chuyển khoản đối soát tay). Thuê bao đang quá hạn hay
    /// tạm khoá thì đang dùng lại, kỳ mới bắt đầu từ kỳ đã trả (hay từ bây giờ nếu kỳ đó đã qua).
    pub(crate) async fn mark_paid(
        &self,
        by: PaidBy,
        id: Uuid,
        provider_reference: String,
        paid_at: Option<Timestamp>,
        received: Option<Money>,
        payment: Option<Uuid>,
    ) -> Result<billing_period::Model, Error> {
        let at = now();
        let (reason, actor) = match by {
            PaidBy::Staff(actor) => (&crate::cross_tenant::STAFF_BILLING, actor),
            PaidBy::Ledger => (&crate::cross_tenant::PAYMENTS, Actor::system()),
        };
        let transaction = self.every(reason)?.begin_write().await?;
        // Khoá thuê bao trước kỳ (như `change` và job vòng đời): cùng thứ tự khoá, không deadlock trên Postgres.
        let owner = transaction
            .find::<billing_period::Model>()
            .filter(billing_period::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| billing_period_not_found(id))?;
        lock_subscription(&transaction, TenantId::from_uuid(owner.tenant_id.as_uuid())).await?;
        let period = lock_period(&transaction, id).await?;
        if period.status != "open" {
            return Err(billing_period_not_payable());
        }
        // Tiền về qua cổng thanh toán: `ledger` ghi nhận cả khoản thu thiếu (đối soát
        // `accept_received`), nên chỉ coi là đã trả khi số thực thu đủ số của kỳ, cùng loại tiền.
        if let Some(received) = received {
            let due = Money::from_columns(period.amount_minor, &period.amount_currency)?;
            if !covers(received, due) {
                return Err(billing_period_underpaid(received, due));
            }
        }
        let tenant = TenantId::from_uuid(period.tenant_id.as_uuid());
        let window = (period.period_start, period.period_end);
        let mut voided_renewal = None;
        let paid = saved_period(
            transaction
                .update::<billing_period::Model>()
                .set(billing_period::Model::STATUS, "paid".to_owned())
                .set(billing_period::Model::PAID_AT, Some(paid_at.unwrap_or(at)))
                .set(billing_period::Model::PROVIDER_REFERENCE, Some(provider_reference))
                .set(billing_period::Model::PAYMENT_ID, payment)
                .set(billing_period::Model::UPDATED_AT, at)
                .filter(billing_period::Model::ID.eq(id))
                .returning()
                .await?,
            id,
        )?;
        let event = events::BillingPeriodPaid {
            tenant_id: tenant.as_uuid(),
            reference: paid.reference.clone(),
            amount: paid.amount_minor.to_string(),
            currency: paid.amount_currency.clone(),
        };
        self.record_event(&transaction, actor, tenant.as_uuid(), &event).await?;
        if let Some(sub) = lock_subscription(&transaction, tenant).await?
            && ["past_due", "suspended"].contains(&sub.status.as_str())
        {
            let price = price_of(&transaction, sub.price_id).await?;
            // Kỳ tỉ lệ chỉ phủ phần còn lại của kỳ đang chạy: trả nó không dời mốc kỳ (dời thì kỳ không còn là
            // một chu kỳ trọn, lần đổi gói sau đo sai).
            // Kỳ đó đã hết thì vẫn giữ mốc: bước vòng đời kế gia hạn và đòi kỳ `renewal` đúng giá, không cho
            // nguyên một kỳ mới vì trả phần bù.
            let (start, end) = if paid.kind == "proration" {
                (sub.current_period_start, sub.current_period_end)
            } else if window.1 > at {
                window
            } else {
                (at, period_end(at, price.as_ref())?)
            };
            // Trả kỳ tỉ lệ khi kỳ đang chạy đã hết mà kỳ kế có giá: kỳ `renewal` đã trả thì về `active` với mốc cũ
            // (bước vòng đời kế gia hạn bằng kỳ đã trả); chưa trả thì còn nợ gia hạn — giữ nguyên trạng thái và hạn ân
            // hạn (không ân hạn lại từ đầu), áp gói / giá kỳ kế như `renew` khi chưa trả, và bảo đảm có kỳ `renewal`
            // để trả (`past_due` không tự gia hạn).
            let next_plan = sub.scheduled_plan_id.unwrap_or(sub.plan_id);
            let next_price_id =
                if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id };
            let next_price = price_of(&transaction, next_price_id).await?;
            let mut renewal_owed = false;
            // Hẹn huỷ cuối kỳ: không lập kỳ gia hạn — về `active` với mốc đã hết, bước vòng đời kế huỷ như hẹn.
            if paid.kind == "proration"
                && !sub.cancel_at_period_end
                && sub.current_period_end <= at
                && next_price.as_ref().is_some_and(|row| row.amount_minor > 0)
            {
                let (found, voided) =
                    self.ensure_renewal(&transaction, &sub, next_plan, next_price.as_ref()).await?;
                voided_renewal = voided;
                renewal_owed = !found.is_some_and(|row| row.status == "paid");
                let plan_changed = next_plan != sub.plan_id || next_price_id != sub.price_id;
                if renewal_owed && plan_changed {
                    let before = SubscriptionSnapshot::of(&sub);
                    let after = saved_subscription(
                        transaction
                            .update::<subscription::Model>()
                            .set(subscription::Model::PLAN_ID, next_plan)
                            .set(subscription::Model::PRICE_ID, next_price_id)
                            .set(subscription::Model::SCHEDULED_PLAN_ID, None)
                            .set(subscription::Model::SCHEDULED_PRICE_ID, None)
                            .set(subscription::Model::UPDATED_AT, at)
                            .filter(subscription::Model::ID.eq(sub.id))
                            .filter(subscription::Model::TENANT_ID.eq(sub.tenant_id))
                            .returning()
                            .await?,
                    )?;
                    let tenant = sub.tenant_id.as_uuid();
                    let event = events::SubscriptionPlanChanged {
                        tenant_id: tenant,
                        before,
                        after: SubscriptionSnapshot::of(&after),
                        store: None,
                        scheduled: Some(false),
                    };
                    self.record_event(&transaction, Actor::system(), tenant, &event).await?;
                    let event = events::EntitlementsChanged { tenant_id: tenant };
                    self.record_event(&transaction, Actor::system(), tenant, &event).await?;
                }
            }
            // Còn kỳ đầu / kỳ tỉ lệ khác chưa trả tới hạn thì vẫn quá hạn.
            let still_due = renewal_owed || overdue(&transaction, &sub, at).await?;
            if !still_due {
                self.move_to(&transaction, sub, "active", at, |row| {
                    row.set(subscription::Model::CURRENT_PERIOD_START, start)
                        .set(subscription::Model::CURRENT_PERIOD_END, end)
                        .set(subscription::Model::GRACE_ENDS_AT, None)
                        .set(subscription::Model::SUSPENDED_AT, None)
                })
                .await?;
            }
        }
        transaction.commit().await?;
        self.cache.forget(tenant);
        if let Some(period) = voided_renewal {
            self.cancel_period_payments(period).await;
        }
        Ok(paid)
    }

    /// Khoản `payment` (`ledger` báo đã thu `received`, mã của đối tác `reference`) đến cho kỳ `id` mà kỳ không còn mở
    /// (`mark_paid` trả `not_payable`): quyết tính, mở mục đối soát hay hoàn.
    ///
    /// - Kỳ đã trả bằng chính khoản này → tính (event đến lại; bên gọi báo `ledger` giữ). So theo id lượt thu `ledger`,
    ///   không theo mã đối tác; kỳ trả trước khi có cột `payment_id` (null) thì so mã `reference` với
    ///   `provider_reference` như trước — event cũ đến lại không bị hoàn nhầm (kiểm độc lập #698, H1).
    /// - Khoản thu thiếu (số nhận nhỏ hơn số của kỳ, hay khác loại tiền) → mục đối soát: người đối soát đã chấp nhận số
    ///   đó, không tự hoàn trái quyết định của họ (M2, N4) — ở mọi trạng thái của kỳ.
    /// - Kỳ đã huỷ, hay đã trả bằng một lượt thu khác của `ledger` → hoàn.
    /// - Kỳ trả tay (không có lượt thu `ledger`) mà mã không khớp → mục đối soát, không tự hoàn (N2): có thể chính là
    ///   khoản người vận hành đã ghi tay.
    ///
    /// Đọc bản commit mới nhất (`read_latest()`): gọi ngay sau khi `mark_paid` thấy kỳ không còn mở, read replica có
    /// thể chưa thấy.
    pub(crate) async fn claim_closed_period(
        &self,
        id: Uuid,
        payment: Option<Uuid>,
        reference: &str,
        received: Option<Money>,
    ) -> Result<PeriodClaim, Error> {
        let period = self
            .every(&crate::cross_tenant::PAYMENTS)?
            .read_latest()
            .find::<billing_period::Model>()
            .filter(billing_period::Model::ID.eq(id))
            .one()
            .await?;
        let Some(period) = period else {
            return Ok(PeriodClaim::Unclaimed("period_not_found"));
        };
        let paid_by_this = period.status == "paid"
            && match (period.payment_id, payment) {
                (Some(paid_by), Some(payment)) => paid_by == payment,
                (Some(_), None) => false,
                (None, _) => period.provider_reference.as_deref() == Some(reference),
            };
        if paid_by_this {
            return Ok(PeriodClaim::Counted);
        }
        if let Some(received) = received {
            let due = Money::from_columns(period.amount_minor, &period.amount_currency)?;
            if !covers(received, due) {
                return Ok(PeriodClaim::Review("underpaid"));
            }
        }
        Ok(match (period.status.as_str(), period.payment_id) {
            ("void", _) => PeriodClaim::Unclaimed("period_voided"),
            ("paid", Some(_)) => PeriodClaim::Unclaimed("paid_by_another_payment"),
            ("paid", None) => PeriodClaim::Review("paid_by_hand"),
            _ => PeriodClaim::Review("period_not_open"),
        })
    }

    /// Nhà vận hành huỷ kỳ `id` chưa trả (lập nhầm, hay không thu nữa). Thuê bao đang quá hạn / tạm khoá vì kỳ đó thì
    /// xét lại như khi trả tiền: không còn nợ thì đang dùng lại; kỳ huỷ là kỳ gia hạn còn nợ thì lập lại kỳ gia hạn theo
    /// giá kỳ kế (vẫn quá hạn, giữ hạn ân hạn) — không bao giờ kẹt ở quá hạn mà không còn kỳ nào để trả.
    pub(crate) async fn void_period(
        &self,
        actor: Actor,
        id: Uuid,
    ) -> Result<billing_period::Model, Error> {
        let at = now();
        let transaction = self.every(&crate::cross_tenant::STAFF_BILLING)?.begin_write().await?;
        // Khoá thuê bao trước kỳ (như `mark_paid`, `change`, job vòng đời): một thứ tự khoá, không deadlock trên Postgres.
        let owner = transaction
            .find::<billing_period::Model>()
            .filter(billing_period::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| billing_period_not_found(id))?;
        let sub =
            lock_subscription(&transaction, TenantId::from_uuid(owner.tenant_id.as_uuid())).await?;
        let period = lock_period(&transaction, id).await?;
        if period.status != "open" {
            return Err(billing_period_not_payable());
        }
        // Kỳ đã có hoá đơn mà `invoices` tắt: từ chối TRƯỚC khi ghi — huỷ kỳ mà để hoá đơn còn hiệu lực là sai chứng
        // từ, và bật lại module cũng không ai xử lý.
        if period.invoice_id.is_some() && self.invoices.is_none() {
            return Err(crate::billing::invoicing_unavailable());
        }
        let tenant = period.tenant_id.as_uuid();
        let voided = saved_period(
            transaction
                .update::<billing_period::Model>()
                .set(billing_period::Model::STATUS, "void".to_owned())
                .set(billing_period::Model::UPDATED_AT, at)
                .filter(billing_period::Model::ID.eq(id))
                .returning()
                .await?,
            id,
        )?;
        let event =
            events::BillingPeriodVoided { tenant_id: tenant, reference: voided.reference.clone() };
        self.record_event(&transaction, actor, tenant, &event).await?;
        if voided.invoice_id.is_some() {
            // Cùng transaction: hoá đơn của kỳ chắc chắn được xử lý (job thử lại khi lỗi).
            self.enqueue_void_invoice(&transaction, id).await?;
        }
        let mut rebilled = None;
        if let Some(sub) = sub
            && sub.id == voided.subscription_id
            && ["past_due", "suspended"].contains(&sub.status.as_str())
        {
            rebilled = self.settle_after_void(&transaction, sub, at).await?;
        }
        transaction.commit().await?;
        self.cache.forget(TenantId::from_uuid(tenant));
        // Lượt thu còn chờ của kỳ (link còn hạn) thôi là "đang chờ"; đường hoàn ở trên vẫn bắt được tiền về.
        self.cancel_period_payments(id).await;
        if let Some(other) = rebilled {
            self.cancel_period_payments(other).await;
        }
        // Hoá đơn của kỳ do job xử lý (huỷ hay điều chỉnh giảm, có thể gọi nhà cung cấp; lỗi thì thử lại): API
        // trả kỳ đã huỷ, không chờ.
        Ok(voided)
    }

    /// Thuê bao `sub` (đang khoá, `past_due` / `suspended`) vừa có một kỳ bị huỷ: còn nợ gia hạn (kỳ đã hết, kỳ kế có
    /// giá, không hẹn huỷ) thì bảo đảm có kỳ `renewal` để trả và giữ nguyên trạng thái; không còn nợ (cả kỳ đầu / tỉ lệ
    /// tới hạn) thì đang dùng lại, giữ mốc kỳ (kỳ đã hết thì bước vòng đời kế gia hạn / huỷ như thường). Trả id kỳ
    /// gia hạn lệch giá vừa bị huỷ để lập lại, nếu có.
    async fn settle_after_void(
        &self,
        transaction: &AllTenantsTx,
        sub: subscription::Model,
        at: Timestamp,
    ) -> Result<Option<Uuid>, Error> {
        let next_plan = sub.scheduled_plan_id.unwrap_or(sub.plan_id);
        let next_price_id =
            if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id };
        let next_price = price_of(transaction, next_price_id).await?;
        let mut owed = false;
        let mut voided = None;
        if !sub.cancel_at_period_end
            && sub.current_period_end <= at
            && next_price.as_ref().is_some_and(|row| row.amount_minor > 0)
        {
            let (found, other) =
                self.ensure_renewal(transaction, &sub, next_plan, next_price.as_ref()).await?;
            voided = other;
            owed = !found.is_some_and(|row| row.status == "paid");
        }
        if !owed && !overdue(transaction, &sub, at).await? {
            self.move_to(transaction, sub, "active", at, |row| {
                row.set(subscription::Model::GRACE_ENDS_AT, None)
                    .set(subscription::Model::SUSPENDED_AT, None)
            })
            .await?;
        }
        Ok(voided)
    }
}
