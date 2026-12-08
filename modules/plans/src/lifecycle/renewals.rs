//! Kỳ gia hạn (`renewal`): lập trước hạn, lập lại khi giá kỳ kế đổi, huỷ kỳ lệch giá (tách khỏi `lifecycle.rs` theo
//! trách nhiệm). Mọi hàm ghi ở đây chạy khi bên gọi giữ khoá dòng thuê bao.

use super::*;

/// Kỳ gia hạn chưa huỷ bắt đầu ở `current_period_end` của `sub` (lập sẵn trước hạn, hay lập lại sau khi
/// đổi gói). So mốc theo giây trong Rust: không so bằng timestamp trong SQL (SQLite lưu chuỗi).
pub(super) async fn next_renewal<H: Handle<Access = EveryTenant>>(
    connection: &H,
    sub: &subscription::Model,
) -> Result<Option<billing_period::Model>, Error> {
    let start = sub.current_period_end;
    let rows = connection
        .find::<billing_period::Model>()
        .filter(billing_period::Model::TENANT_ID.eq(sub.tenant_id))
        .filter(billing_period::Model::SUBSCRIPTION_ID.eq(sub.id))
        .filter(billing_period::Model::KIND.eq("renewal".to_owned()))
        .filter(billing_period::Model::STATUS.ne("void".to_owned()))
        .filter(billing_period::Model::PERIOD_START.gte(start - Duration::from_secs(1)))
        .all()
        .await?;
    Ok(rows.into_iter().find(|row| row.period_start.as_unix_seconds() == start.as_unix_seconds()))
}

/// Thuê bao `sub` (bản đọc) đã tới `lead_days` (của gói kỳ kế) trước hết kỳ, kỳ kế có giá, mà chưa có kỳ gia hạn đúng
/// giá (hay đã trả): `run_renewals` cần khoá và xét lại.
async fn renewal_needed<H: Handle<Access = EveryTenant>>(
    read: &H,
    sub: &subscription::Model,
    lead_days: Option<i32>,
    at: Timestamp,
) -> Result<bool, Error> {
    let plan_id = sub.scheduled_plan_id.unwrap_or(sub.plan_id);
    let price_id =
        if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id };
    let price_id = super::billed_price(read, plan_id, price_id).await?;
    let Some(lead_days) = lead_days else {
        return Ok(false);
    };
    if sub.current_period_end - Duration::from_hours(24 * (i64::from(lead_days))) > at {
        return Ok(false);
    }
    let Some(chosen) = price_of(read, price_id).await?.filter(|row| row.amount_minor > 0) else {
        return Ok(false);
    };
    let found = next_renewal(read, sub).await?;
    Ok(!found.is_some_and(|found| {
        found.status != "open" || renewal_matches(&found, plan_id, Some(&chosen))
    }))
}

/// Kỳ gia hạn kế đã trả theo giá cũ: không đổi giá áp cho kỳ đó được.
pub(super) fn renewal_already_paid(start: Timestamp) -> Error {
    Error::conflict(
        "plans.renewal_already_paid",
        "The next period, from {start}, is already paid at the current price: change the plan once it has started.",
    )
    .with_param("start", start.to_string())
}

/// Kỳ gia hạn `found` đúng gói và giá áp cho kỳ kế (giá 0 / không giá: không kỳ nào đúng).
pub(super) fn renewal_matches(
    found: &billing_period::Model,
    plan_id: Uuid,
    price: Option<&price::Model>,
) -> bool {
    price.is_some_and(|price| {
        price.amount_minor > 0
            && found.plan_id == plan_id
            && found.price_id == Some(price.id)
            && found.amount_minor == price.amount_minor
    })
}

impl PlansService {
    /// Giá áp cho kỳ kế của `sub` vừa đổi sang (`plan_id`, `price`) mà kỳ gia hạn kế đã lập sẵn theo giá khác: kỳ
    /// còn mở thì huỷ (hoá đơn của nó do job huỷ / điều chỉnh giảm) và lập lại theo giá mới, trong cùng transaction;
    /// đã trả thì từ chối (`plans.renewal_already_paid`). Chưa có kỳ thì thôi: `run_renewals` / `renew` lập sau, theo
    /// giá mới. Trả id kỳ đã huỷ: bên gọi huỷ lượt thu còn chờ của nó sau commit. Bên gọi giữ khoá dòng thuê bao.
    pub(crate) async fn rebill_renewal(
        &self,
        transaction: &AllTenantsTx,
        sub: &subscription::Model,
        plan_id: Uuid,
        price: Option<&price::Model>,
    ) -> Result<Option<Uuid>, Error> {
        let Some(found) = next_renewal(transaction, sub).await? else {
            return Ok(None);
        };
        if renewal_matches(&found, plan_id, price) {
            return Ok(None);
        }
        if found.status != "open" {
            return Err(renewal_already_paid(sub.current_period_end));
        }
        self.void_renewal(transaction, sub, &found).await?;
        self.open_renewal(transaction, sub, plan_id, price, true).await?;
        Ok(Some(found.id))
    }

    /// Kỳ gia hạn kế của `sub` theo (`plan_id`, `price`), bên gọi giữ khoá dòng thuê bao: có kỳ đúng giá thì trả
    /// nó; kỳ còn mở mà khác giá thì huỷ và lập lại; chưa có thì lập (giá 0 / không giá: không lập). Trả kỳ đã có
    /// (để biết đã trả chưa; `None` khi vừa lập mới hay không cần kỳ) và id kỳ vừa huỷ — bên gọi huỷ lượt thu còn
    /// chờ của nó sau commit ([`cancel_period_payments`](Self::cancel_period_payments)).
    pub(super) async fn ensure_renewal(
        &self,
        transaction: &AllTenantsTx,
        sub: &subscription::Model,
        plan_id: Uuid,
        price: Option<&price::Model>,
    ) -> Result<(Option<billing_period::Model>, Option<Uuid>), Error> {
        match next_renewal(transaction, sub).await? {
            Some(found) if found.status != "open" || renewal_matches(&found, plan_id, price) => {
                Ok((Some(found), None))
            }
            Some(found) => {
                self.void_renewal(transaction, sub, &found).await?;
                self.open_renewal(transaction, sub, plan_id, price, true).await?;
                Ok((None, Some(found.id)))
            }
            None => {
                // Mã gốc đã thuộc một kỳ đã huỷ: kỳ lập lại mang mã riêng.
                let base = period_reference(sub.id, sub.current_period_end, "renewal");
                let taken = transaction
                    .find::<billing_period::Model>()
                    .filter(billing_period::Model::TENANT_ID.eq(sub.tenant_id))
                    .filter(billing_period::Model::REFERENCE.eq(base))
                    .exists()
                    .await?;
                self.open_renewal(transaction, sub, plan_id, price, taken).await?;
                Ok((None, None))
            }
        }
    }

    /// Lập kỳ gia hạn kế của `sub` theo `price` (giá 0 / không giá: không lập).
    async fn open_renewal(
        &self,
        transaction: &AllTenantsTx,
        sub: &subscription::Model,
        plan_id: Uuid,
        price: Option<&price::Model>,
        reissued: bool,
    ) -> Result<(), Error> {
        let Some(price) = price.filter(|row| row.amount_minor > 0) else {
            return Ok(());
        };
        let start = sub.current_period_end;
        let period = NewPeriod {
            kind: "renewal",
            plan_id,
            price_id: Some(price.id),
            amount: price.amount_minor,
            currency: &price.amount_currency,
            start,
            end: period_end(start, Some(price))?,
            due: start,
            reissued,
        };
        self.insert_period(transaction, sub, period).await
    }

    /// Huỷ kỳ gia hạn `found` còn mở của `sub` (như `void_period`, trong transaction của bên gọi).
    pub(super) async fn void_renewal(
        &self,
        transaction: &AllTenantsTx,
        sub: &subscription::Model,
        found: &billing_period::Model,
    ) -> Result<(), Error> {
        let start = sub.current_period_end;
        if found.invoice_id.is_some() && self.invoices.is_none() {
            return Err(crate::billing::invoicing_unavailable());
        }
        // Có điều kiện `open`: lần thu tiền đến cùng lúc đã trả kỳ thì không huỷ kỳ đã trả.
        let voided = transaction
            .update::<billing_period::Model>()
            .set(billing_period::Model::STATUS, "void".to_owned())
            .set(billing_period::Model::UPDATED_AT, now())
            .filter(billing_period::Model::ID.eq(found.id))
            .filter(billing_period::Model::TENANT_ID.eq(sub.tenant_id))
            .filter(billing_period::Model::STATUS.eq("open".to_owned()))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| renewal_already_paid(start))?;
        let tenant = sub.tenant_id.as_uuid();
        let event =
            events::BillingPeriodVoided { tenant_id: tenant, reference: voided.reference.clone() };
        self.record_event(transaction, Actor::system(), tenant, &event).await?;
        if voided.invoice_id.is_some() {
            self.enqueue_void_invoice(transaction, voided.id).await?;
        }
        Ok(())
    }

    /// Huỷ lượt thu còn chờ của kỳ `id` vừa huỷ (sau commit, không trong transaction): tiền vẫn về sau đó là tiền
    /// về muộn — `ledger` mở mục `late_payment` và `plans` hoàn khoản không được tính. Lỗi chỉ ghi log.
    pub(crate) async fn cancel_period_payments(&self, id: Uuid) {
        let Some(ledger) = &self.ledger else { return };
        let cancelled = match self.operator() {
            Ok(operator) => {
                ledger.cancel_payments(&operator, "plans", &id.to_string(), "period_voided").await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = cancelled {
            tracing::warn!(billing_period_id = %id, code = error.code(), "pending payments of a voided period not cancelled");
        }
    }

    /// Lập kỳ thanh toán sắp tới cho thuê bao có giá > 0 trong `renewal_lead_days` trước khi hết
    /// kỳ (không trùng). Trả số kỳ đã lập.
    ///
    /// Chỉ đọc thuê bao hết kỳ trong `renewal_lead_days` lớn nhất, duyệt hết theo keyset trên `id` (thuê bao đã có kỳ
    /// không chiếm chỗ thuê bao sau); `renewal_lead_days` của mọi gói đọc một lần. Lỗi của một khách chỉ ghi log.
    pub(crate) async fn run_renewals(&self, at: Timestamp) -> Result<usize, Error> {
        let every = self.every(&crate::cross_tenant::RENEWALS)?;
        // Danh sách quyết việc còn phải làm: đọc bản đã commit mới nhất, không bản sao đọc có thể trễ.
        let read = every.read_latest();
        let lead: std::collections::HashMap<Uuid, i32> = read
            .find::<plan::Model>()
            .select((plan::Model::ID, plan::Model::RENEWAL_LEAD_DAYS))
            .all()
            .await?
            .into_iter()
            .collect();
        let Some(longest) = lead.values().copied().max() else {
            return Ok(0);
        };
        let horizon = at + Duration::from_hours(24 * (i64::from(longest.max(0))));
        let mut opened = 0;
        let mut after = Uuid::nil();
        loop {
            let due = read
                .find::<subscription::Model>()
                .filter(
                    subscription::Model::STATUS.is_in(["trialing", "active"].map(str::to_owned)),
                )
                .filter(subscription::Model::CANCEL_AT_PERIOD_END.eq(false))
                .filter(subscription::Model::CURRENT_PERIOD_END.gt(at))
                .filter(subscription::Model::CURRENT_PERIOD_END.lte(horizon))
                .filter(subscription::Model::ID.gt(after))
                .order_asc(subscription::Model::ID)
                .limit(BATCH * 10)
                .all()
                .await?;
            let full = due.len() as u64 == BATCH * 10;
            if let Some(last) = due.last() {
                after = last.id;
            }
            for candidate in due {
                let plan_id = candidate.scheduled_plan_id.unwrap_or(candidate.plan_id);
                // Lọc trước trên bản đọc (chưa tới `renewal_lead_days`, hay đã có kỳ đúng giá): không mở transaction ghi
                // cho thuê bao không cần gì — trên SQLite mỗi transaction ghi chặn mọi lệnh ghi khác.
                let wanted = async {
                    if !renewal_needed(&read, &candidate, lead.get(&plan_id).copied(), at).await? {
                        return Ok(false);
                    }
                    self.open_renewal_ahead(&every, &candidate, at).await
                };
                match wanted.await {
                    Ok(true) => opened += 1,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(tenant_id = %candidate.tenant_id.as_uuid(), code = error.code(), error = %error, "renewal period not opened; retried on the next run");
                    }
                }
            }
            if !full {
                break;
            }
        }
        Ok(opened)
    }

    /// Khoá thuê bao của `candidate`, xét lại và lập kỳ gia hạn kế nếu vẫn cần; `true` khi đã lập.
    async fn open_renewal_ahead(
        &self,
        every: &autoxide_kernel::db::AllTenants<'_>,
        candidate: &subscription::Model,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let transaction = every.begin_write().await?;
        let tenant = TenantId::from_uuid(candidate.tenant_id.as_uuid());
        let Some(sub) = lock_subscription(&transaction, tenant).await? else {
            return Ok(false);
        };
        if !["trialing", "active"].contains(&sub.status.as_str())
            || sub.cancel_at_period_end
            || sub.current_period_end <= at
        {
            return Ok(false);
        }
        let plan_id = sub.scheduled_plan_id.unwrap_or(sub.plan_id);
        let price_id =
            if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id };
        let price_id = super::billed_price(&transaction, plan_id, price_id).await?;
        let Some(plan) =
            transaction.find::<plan::Model>().filter(plan::Model::ID.eq(plan_id)).one().await?
        else {
            return Ok(false);
        };
        if sub.current_period_end - Duration::from_hours(24 * (i64::from(plan.renewal_lead_days)))
            > at
        {
            return Ok(false);
        }
        let Some(chosen) =
            price_of(&transaction, price_id).await?.filter(|row| row.amount_minor > 0)
        else {
            return Ok(false);
        };
        if next_renewal(&transaction, &sub).await?.is_some_and(|found| {
            found.status != "open" || renewal_matches(&found, plan_id, Some(&chosen))
        }) {
            transaction.rollback().await?;
            return Ok(false);
        }
        // Kỳ, job lập hoá đơn và event trong một transaction ghi ngắn.
        let (_, voided) = self.ensure_renewal(&transaction, &sub, plan_id, Some(&chosen)).await?;
        transaction.commit().await?;
        if let Some(period) = voided {
            self.cancel_period_payments(period).await;
        }
        Ok(true)
    }
}
