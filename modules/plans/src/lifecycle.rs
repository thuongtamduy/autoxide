//! Vòng đời thuê bao (bước 35 phần E): dùng thử → đang dùng → quá hạn (ân hạn) → tạm khoá (chỉ
//! đọc) → huỷ (chỉ đọc, giữ dữ liệu) → xoá. Job gọi với `now` của nó (test truyền đồng hồ giả qua
//! dữ liệu). Mọi chuyển trạng thái: khoá dòng thuê bao, xét lại trạng thái, rồi mới đổi — job và lần
//! thu tiền đến cùng lúc không đè nhau.
//!
//! Chưa có cổng thanh toán (bước 36): kỳ thanh toán `open` chỉ được nhà vận hành đánh dấu đã trả
//! (`mark-paid`) hay huỷ (`void`).

use autoxide_kernel::db::{
    AllTenantsTx, Cond, EveryTenant, Executor, Handle, Queries as _, TenantKey, Update,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event};
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::mail::MailTemplate;
use autoxide_kernel::unstable::tenancy::TenantChanges;
use uuid::Uuid;

use crate::entity::{billing_period, plan, price, subscription};
use crate::events::{self, SubscriptionSnapshot};
use crate::service::{
    PlansService, invalid_transition, key, now, period_end, plan_not_active, plan_not_found,
    price_not_found, saved_subscription, subscription_not_found,
};

mod proration;
mod reminders;
mod renewals;
mod self_service;

pub(crate) use self_service::currency_mismatch;

/// Câu `UPDATE` thuê bao đang dựng (`move_to` thêm cột theo từng bước của vòng đời).
type SubscriptionUpdate<'t> = Update<'t, EveryTenant, subscription::Model>;

/// Đọc và khoá thuê bao của khách `tenant` tới hết `transaction`.
pub(crate) async fn lock_subscription(
    transaction: &AllTenantsTx,
    tenant: TenantId,
) -> Result<Option<subscription::Model>, Error> {
    transaction
        .find::<subscription::Model>()
        .for_update()
        .filter(subscription::Model::TENANT_ID.eq(key(tenant)))
        .one()
        .await
}

/// Đọc và khoá kỳ thanh toán `id` (mọi khách: nhà vận hành) tới hết `transaction`.
async fn lock_period(transaction: &AllTenantsTx, id: Uuid) -> Result<billing_period::Model, Error> {
    transaction
        .find::<billing_period::Model>()
        .for_update()
        .filter(billing_period::Model::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| billing_period_not_found(id))
}

/// Giá `id` (nếu có).
async fn price_of<H: Handle>(
    connection: &H,
    id: Option<Uuid>,
) -> Result<Option<price::Model>, Error> {
    match id {
        Some(id) => connection.find::<price::Model>().filter(price::Model::ID.eq(id)).one().await,
        None => Ok(None),
    }
}

/// Giá tính cho thuê bao trên gói `plan`: giá đã chọn; chưa chọn mà gói có giá định kỳ đang bán (thuê bao từ trước khi
/// giá bắt buộc, hay gói có giá về sau) thì giá đang bán đầu tiên của gói (cũ nhất) — không gia hạn "không giá" miễn phí
/// mãi trên gói có giá. Gói không giá nào: `None` (miễn phí).
pub(crate) async fn billed_price<H: Handle>(
    connection: &H,
    plan: Uuid,
    chosen: Option<Uuid>,
) -> Result<Option<Uuid>, Error> {
    if chosen.is_some() {
        return Ok(chosen);
    }
    Ok(connection
        .find::<price::Model>()
        .filter(price::Model::PLAN_ID.eq(plan))
        .filter(price::Model::ACTIVE.eq(true))
        .filter(price::Model::KIND.eq("recurring".to_owned()))
        .order_asc(price::Model::ID)
        .one()
        .await?
        .map(|row| row.id))
}

/// Có kỳ đầu / kỳ tỉ lệ chưa trả đã tới hạn không.
async fn overdue(
    connection: &AllTenantsTx,
    sub: &subscription::Model,
    at: Timestamp,
) -> Result<bool, Error> {
    // Lọc theo khách trước: dùng index `(tenant_id, …)`, không quét cả bảng kỳ thanh toán (tăng theo tháng).
    connection
        .find::<billing_period::Model>()
        .filter(billing_period::Model::TENANT_ID.eq(sub.tenant_id))
        .filter(billing_period::Model::SUBSCRIPTION_ID.eq(sub.id))
        .filter(billing_period::Model::STATUS.eq("open".to_owned()))
        .filter(billing_period::Model::KIND.is_in(["initial", "proration"].map(str::to_owned)))
        .filter(billing_period::Model::DUE_AT.lte(at))
        .exists()
        .await
}

/// Dòng duy nhất một câu `UPDATE … RETURNING` trên kỳ `id` đang khoá trả về.
fn saved_period(
    rows: Vec<billing_period::Model>,
    id: Uuid,
) -> Result<billing_period::Model, Error> {
    rows.into_iter().next().ok_or_else(|| billing_period_not_found(id))
}

/// Gói `id`, không có thì lỗi.
async fn plan_of<H: Handle>(connection: &H, id: Uuid) -> Result<plan::Model, Error> {
    connection
        .find::<plan::Model>()
        .filter(plan::Model::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| plan_not_found(id))
}

/// Lô thuê bao mỗi câu đọc của job.
const BATCH: u64 = 100;

/// Đổi gói do chính khách yêu cầu.
#[derive(Debug, Clone)]
pub(crate) struct ChangeInput {
    pub plan_id: Uuid,
    pub price_id: Option<Uuid>,
    pub billing_email: Option<String>,
}

/// Mã tham chiếu của kỳ thanh toán: `plans:<subscription_id>:<period_start>:<kind>`.
fn period_reference(subscription: Uuid, start: Timestamp, kind: &str) -> String {
    format!("plans:{subscription}:{}:{kind}", start.as_unix_seconds())
}

impl PlansService {
    // ---- Job ----------------------------------------------------------------------------------

    /// Chuyển các thuê bao tới hạn tại `at` theo bảng vòng đời; trả số thuê bao đã đổi.
    ///
    /// Chỉ chọn thuê bao THẬT SỰ tới hạn (thuê bao `suspended` chỉ khi đã qua `suspend_days` của gói), duyệt hết theo
    /// keyset trên `id` (lô [`BATCH`], tới hết trong một lượt — lượt sau lại từ đầu, nên không giới hạn số lô: giới hạn
    /// thì đuôi danh sách không bao giờ tới lượt): dòng không tiến được không chiếm chỗ của dòng sau. Lỗi của một khách
    /// chỉ ghi log rồi sang khách kế; cả lượt chỉ lỗi khi mọi khách đều lỗi.
    pub(crate) async fn run_lifecycle(&self, at: Timestamp) -> Result<usize, Error> {
        let read = self.every("step the subscriptions of every tenant").read();
        let text = |value: &str| value.to_owned();
        let days = |value: i32| Duration::from_hours(24 * (i64::from(value)));
        // Thời hạn tạm khoá khác nhau theo gói: một nhánh cho mỗi giá trị `suspend_days` (ít giá trị khác nhau).
        let plans: Vec<(Uuid, i32)> = read
            .find::<plan::Model>()
            .select((plan::Model::ID, plan::Model::SUSPEND_DAYS))
            .all()
            .await?;
        let mut by_days: std::collections::BTreeMap<i32, Vec<Uuid>> =
            std::collections::BTreeMap::new();
        for (id, suspend_days) in plans {
            by_days.entry(suspend_days).or_default().push(id);
        }
        // Tới hạn ở một trong các nhánh (`any` chỉ gom các nhánh; mỗi nhánh là AND của nó).
        let mut due = Cond::any()
            .with(
                Cond::all()
                    .with(subscription::Model::STATUS.is_in([text("trialing"), text("active")]))
                    .with(subscription::Model::CURRENT_PERIOD_END.lte(at)),
            )
            .with(
                Cond::all()
                    .with(subscription::Model::STATUS.eq(text("past_due")))
                    .with(subscription::Model::GRACE_ENDS_AT.lte(Some(at))),
            )
            .with(
                Cond::all()
                    .with(subscription::Model::STATUS.eq(text("canceled")))
                    .with(subscription::Model::DELETE_AFTER.lte(Some(at))),
            );
        for (suspend_days, ids) in by_days {
            due = due.with(
                Cond::all()
                    .with(subscription::Model::STATUS.eq(text("suspended")))
                    .with(subscription::Model::PLAN_ID.is_in(ids))
                    .with(subscription::Model::SUSPENDED_AT.lte(Some(at - days(suspend_days)))),
            );
        }
        let mut tenants = Vec::new();
        let mut after = Uuid::nil();
        loop {
            let rows: Vec<(Uuid, TenantKey)> = read
                .find::<subscription::Model>()
                .filter(due.clone())
                .filter(subscription::Model::ID.gt(after))
                .order_asc(subscription::Model::ID)
                .limit(BATCH)
                .select((subscription::Model::ID, subscription::Model::TENANT_ID))
                .all()
                .await?;
            let full = rows.len() as u64 == BATCH;
            if let Some((last, _)) = rows.last() {
                after = *last;
            }
            tenants.extend(rows.into_iter().map(|(_, tenant)| tenant));
            if !full {
                break;
            }
        }
        // Kỳ đầu / tỉ lệ chưa trả tới hạn của thuê bao còn đang dùng: thành quá hạn. Thuê bao đã quá hạn / tạm khoá
        // vẫn còn kỳ mở — không chọn lại chúng (không làm gì được, lại chiếm lô).
        let mut after = Uuid::nil();
        loop {
            let using = read
                .sub(subscription::Model::ID)
                .filter(subscription::Model::STATUS.is_in([text("trialing"), text("active")]));
            let rows: Vec<(Uuid, TenantKey)> = read
                .find::<billing_period::Model>()
                .filter(billing_period::Model::STATUS.eq(text("open")))
                .filter(billing_period::Model::KIND.is_in([text("initial"), text("proration")]))
                .filter(billing_period::Model::DUE_AT.lte(at))
                .filter(billing_period::Model::SUBSCRIPTION_ID.in_sub(using))
                .filter(billing_period::Model::ID.gt(after))
                .order_asc(billing_period::Model::ID)
                .limit(BATCH)
                .select((billing_period::Model::ID, billing_period::Model::TENANT_ID))
                .all()
                .await?;
            let full = rows.len() as u64 == BATCH;
            if let Some((last, _)) = rows.last() {
                after = *last;
            }
            tenants.extend(rows.into_iter().map(|(_, tenant)| tenant));
            if !full {
                break;
            }
        }
        tenants.sort_unstable();
        tenants.dedup();
        let mut changed = 0;
        let mut failed = 0;
        let attempted = tenants.len() as u64;
        let mut first_error = None;
        for tenant in tenants {
            let tenant = TenantId::from_uuid(tenant.as_uuid());
            match self.step(tenant, at).await {
                Ok(true) => changed += 1,
                Ok(false) => {}
                Err(error) => {
                    failed += 1;
                    tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "subscription lifecycle step failed; retried on the next run");
                    first_error.get_or_insert(error);
                }
            }
        }
        match first_error {
            Some(error) if failed == attempted => Err(error),
            _ => {
                if failed > 0 {
                    metrics::counter!("plans_lifecycle_failures_total").increment(failed);
                }
                Ok(changed)
            }
        }
    }

    /// Một bước của thuê bao của khách `tenant` tại `at`, nếu tới hạn.
    async fn step(&self, tenant: TenantId, at: Timestamp) -> Result<bool, Error> {
        let every = self.every("step the subscription of a tenant");
        let transaction = every.begin_write().await?;
        let Some(sub) = lock_subscription(&transaction, tenant).await? else {
            return Ok(false);
        };
        let plan = plan_of(&transaction, sub.plan_id).await?;
        let days = |value: i32| Duration::from_hours(24 * (i64::from(value)));
        let mut deleted = false;
        let mut voided = Vec::new();
        let changed = match sub.status.as_str() {
            "trialing" | "active" if sub.current_period_end <= at => {
                if sub.cancel_at_period_end {
                    voided = self.void_open_periods(&transaction, &sub).await?;
                    let delete_after = at + days(plan.retention_days);
                    self.move_to(&transaction, sub, "canceled", at, |row| {
                        row.set(subscription::Model::CANCELED_AT, Some(at))
                            .set(subscription::Model::DELETE_AFTER, Some(delete_after))
                    })
                    .await?;
                } else {
                    self.renew(&transaction, sub, &plan, at).await?;
                }
                true
            }
            "trialing" | "active" if overdue(&transaction, &sub, at).await? => {
                let grace = at + days(plan.grace_days);
                self.move_to(&transaction, sub, "past_due", at, |row| {
                    row.set(subscription::Model::GRACE_ENDS_AT, Some(grace))
                })
                .await?;
                true
            }
            "past_due" if sub.grace_ends_at.is_some_and(|grace| grace <= at) => {
                self.move_to(&transaction, sub, "suspended", at, |row| {
                    row.set(subscription::Model::SUSPENDED_AT, Some(at))
                })
                .await?;
                true
            }
            "suspended"
                if sub.suspended_at.is_some_and(|since| since + days(plan.suspend_days) <= at) =>
            {
                voided = self.void_open_periods(&transaction, &sub).await?;
                let delete_after = at + days(plan.retention_days);
                self.move_to(&transaction, sub, "canceled", at, |row| {
                    row.set(subscription::Model::CANCELED_AT, Some(at))
                        .set(subscription::Model::DELETE_AFTER, Some(delete_after))
                })
                .await?;
                true
            }
            // Hết thời hạn lưu: xoá khách TRƯỚC (ngoài transaction này — database khác, file), rồi
            // mới thành `deleted`; xoá hỏng thì thuê bao vẫn `canceled` tới hạn, lượt sau thử lại.
            "canceled" if sub.delete_after.is_some_and(|after| after <= at) => {
                deleted = true;
                false
            }
            _ => false,
        };
        transaction.commit().await?;
        for period in voided {
            self.cancel_period_payments(period).await;
        }
        if deleted {
            // Khoá hẳn khách (mọi máy chủ ngừng phục vụ) rồi xoá dữ liệu qua kernel — bảng
            // kế toán module khai giữ lại thì còn.
            self.erase_tenant(tenant).await?;
            let transaction = every.begin_write().await?;
            if let Some(sub) = lock_subscription(&transaction, tenant).await?
                && sub.status == "canceled"
            {
                self.move_to(&transaction, sub, "deleted", at, |row| row).await?;
            }
            transaction.commit().await?;
            self.cache.forget(tenant);
            return Ok(true);
        }
        if changed {
            self.cache.forget(tenant);
        }
        // Vừa thành `canceled`: tự xin một lượt xuất dữ liệu cho khách tải về (A-b9). Đọc bản commit mới
        // nhất (`read_latest()`): trạng thái vừa ghi.
        let status = every
            .read_latest()
            .find::<subscription::Model>()
            .filter(subscription::Model::TENANT_ID.eq(key(tenant)))
            .one()
            .await?
            .map(|row| row.status);
        if changed && status.as_deref() == Some("canceled") {
            self.offer_export(tenant).await;
        }
        Ok(changed)
    }

    /// Hết kỳ (dùng thử hay kỳ thường): áp gói hạ đã hẹn; giá 0 → kỳ mới; giá > 0 → kỳ mới nếu kỳ
    /// kế đã trả, không thì quá hạn (ân hạn) và bảo đảm có kỳ thanh toán `renewal` để trả.
    async fn renew(
        &self,
        connection: &AllTenantsTx,
        sub: subscription::Model,
        plan: &plan::Model,
        at: Timestamp,
    ) -> Result<subscription::Model, Error> {
        let plan_id = sub.scheduled_plan_id.unwrap_or(sub.plan_id);
        let price_id =
            if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id };
        let price_id = billed_price(connection, plan_id, price_id).await?;
        let chosen = price_of(connection, price_id).await?;
        let start = sub.current_period_end;
        let mut end = period_end(start, chosen.as_ref())?;
        let charged = chosen.as_ref().is_some_and(|row| row.amount_minor > 0);
        let paid = if charged {
            // Kỳ lệch giá bị huỷ ở đây (hiếm: `change` / `assign` đã lập lại): lượt thu chờ của nó không bị huỷ,
            // tiền về thì đường hoàn `period_voided` trả lại.
            let (found, _) =
                self.ensure_renewal(connection, &sub, plan_id, chosen.as_ref()).await?;
            match found {
                // Kỳ đã trả: dùng đúng khoảng đã mua (đã trả theo giá khác — dữ liệu cũ — thì không được thêm).
                Some(row) if row.status == "paid" => {
                    end = row.period_end;
                    true
                }
                _ => false,
            }
        } else {
            true
        };
        let grace = at + Duration::from_hours(24 * (i64::from(plan.grace_days)));
        let to = if paid { "active" } else { "past_due" };
        self.move_to(connection, sub, to, at, |row| {
            let row = row
                .set(subscription::Model::PLAN_ID, plan_id)
                .set(subscription::Model::PRICE_ID, price_id)
                .set(subscription::Model::SCHEDULED_PLAN_ID, None)
                .set(subscription::Model::SCHEDULED_PRICE_ID, None);
            if paid {
                row.set(subscription::Model::CURRENT_PERIOD_START, start)
                    .set(subscription::Model::CURRENT_PERIOD_END, end)
                    .set(subscription::Model::TRIAL_ENDS_AT, None)
            } else {
                row.set(subscription::Model::GRACE_ENDS_AT, Some(grace))
            }
        })
        .await
    }

    /// Kỳ đầu của thuê bao `sub` vừa bắt đầu dùng (không dùng thử) theo `price`: trả ngay lúc bắt đầu kỳ (giá 0 /
    /// không giá: không lập). Mã gốc đã thuộc một kỳ cũ (huỷ rồi đăng ký lại trong cùng giây) thì kỳ mang mã riêng.
    pub(crate) async fn open_initial(
        &self,
        connection: &AllTenantsTx,
        sub: &subscription::Model,
        price: Option<&price::Model>,
    ) -> Result<(), Error> {
        let Some(price) = price.filter(|row| row.amount_minor > 0) else {
            return Ok(());
        };
        let start = sub.current_period_start;
        let taken = connection
            .find::<billing_period::Model>()
            .filter(billing_period::Model::TENANT_ID.eq(sub.tenant_id))
            .filter(billing_period::Model::REFERENCE.eq(period_reference(sub.id, start, "initial")))
            .exists()
            .await?;
        let period = NewPeriod {
            kind: "initial",
            plan_id: sub.plan_id,
            price_id: Some(price.id),
            amount: price.amount_minor,
            currency: &price.amount_currency,
            start,
            end: sub.current_period_end,
            due: start,
            reissued: taken,
        };
        self.insert_period(connection, sub, period).await
    }

    /// Thêm kỳ thanh toán (không trùng: unique `(tenant_id, reference)`).
    async fn insert_period(
        &self,
        connection: &AllTenantsTx,
        sub: &subscription::Model,
        period: NewPeriod<'_>,
    ) -> Result<(), Error> {
        let NewPeriod { kind, plan_id, price_id, amount, currency, start, end, due, reissued } =
            period;
        let at = now();
        let mut reference = period_reference(sub.id, start, kind);
        // Kỳ tỉ lệ: thêm giá đích — hai lần nâng thật trong cùng một giây (lên hai giá khác nhau) là hai kỳ, không gộp
        // làm một (thu thiếu). Cùng giá đích trong cùng giây là cùng một lần đổi.
        if kind == "proration"
            && let Some(price) = price_id
        {
            reference = format!("{reference}:{price}");
        }
        let period_id = Uuid::now_v7();
        if reissued && let Some(price) = price_id {
            reference = format!("{reference}:{price}:{period_id}");
        }
        let row = billing_period::Model {
            id: period_id,
            tenant_id: sub.tenant_id,
            subscription_id: sub.id,
            kind: kind.to_owned(),
            plan_id,
            price_id,
            period_start: start,
            period_end: end,
            amount_minor: amount,
            amount_currency: currency.to_owned(),
            reference: reference.clone(),
            invoice_id: None,
            invoice_number: None,
            status: "open".to_owned(),
            due_at: due,
            paid_at: None,
            provider_reference: None,
            payment_id: None,
            reminders: "[]".to_owned(),
            created_at: at,
            updated_at: at,
        };
        let inserted = connection
            .insert(row)
            .on_conflict_do_nothing([
                billing_period::Model::TENANT_ID.key(),
                billing_period::Model::REFERENCE.key(),
            ])
            .exec()
            .await?;
        if inserted > 0 {
            if amount > 0 {
                self.enqueue_invoice(connection, period_id).await?;
            }
            let event = events::BillingPeriodOpened {
                tenant_id: sub.tenant_id.as_uuid(),
                kind: kind.to_owned(),
                reference,
                amount: amount.to_string(),
                currency: currency.to_owned(),
                due_at: due,
            };
            self.record_event(connection, Actor::system(), sub.tenant_id.as_uuid(), &event).await?;
        }
        Ok(())
    }

    /// Đổi trạng thái của `sub` sang `to` (kèm `edit`), ghi event trạng thái và quyền dùng.
    async fn move_to<F>(
        &self,
        connection: &AllTenantsTx,
        sub: subscription::Model,
        to: &str,
        at: Timestamp,
        edit: F,
    ) -> Result<subscription::Model, Error>
    where
        F: for<'t> FnOnce(SubscriptionUpdate<'t>) -> SubscriptionUpdate<'t>,
    {
        let from = sub.status.clone();
        let tenant = sub.tenant_id.as_uuid();
        // Chỉ ghi `status`, `updated_at` và các cột `edit` thêm (như các `Set` của `ActiveModel` trước đây).
        let update = connection
            .update::<subscription::Model>()
            .set(subscription::Model::STATUS, to.to_owned());
        let row = saved_subscription(
            edit(update)
                .set(subscription::Model::UPDATED_AT, at)
                .filter(subscription::Model::ID.eq(sub.id))
                .filter(subscription::Model::TENANT_ID.eq(sub.tenant_id))
                .returning()
                .await?,
        )?;
        if from != to {
            let event = events::SubscriptionStatusChanged {
                tenant_id: tenant,
                from: from.clone(),
                to: to.to_owned(),
            };
            self.record_event(connection, Actor::system(), tenant, &event).await?;
            let event = events::EntitlementsChanged { tenant_id: tenant };
            self.record_event(connection, Actor::system(), tenant, &event).await?;
            tracing::info!(tenant_id = %tenant, from = %from, to, "subscription status changed");
        }
        Ok(row)
    }

    /// Thuê bao `sub` sắp thành `canceled`: huỷ mọi kỳ còn mở của nó (như `void_period`, trong transaction của bên gọi)
    /// — không còn dùng thì không nhắc nợ mãi, lượt thu còn chờ của kỳ thôi thu (tiền về muộn đi đường hoàn
    /// `period_voided`), hoá đơn của kỳ do job huỷ / điều chỉnh giảm. Đăng ký lại thì lập kỳ đầu mới. Kỳ đã có hoá đơn
    /// mà `invoices` tắt thì để mở (không xử lý được hoá đơn; như `void_period` từ chối) và ghi log. Trả id kỳ đã huỷ:
    /// bên gọi huỷ lượt thu còn chờ sau commit ([`cancel_period_payments`](Self::cancel_period_payments)).
    pub(crate) async fn void_open_periods(
        &self,
        connection: &AllTenantsTx,
        sub: &subscription::Model,
    ) -> Result<Vec<Uuid>, Error> {
        let open = connection
            .find::<billing_period::Model>()
            .filter(billing_period::Model::SUBSCRIPTION_ID.eq(sub.id))
            .filter(billing_period::Model::TENANT_ID.eq(sub.tenant_id))
            .filter(billing_period::Model::STATUS.eq("open".to_owned()))
            .all()
            .await?;
        let tenant = sub.tenant_id.as_uuid();
        let mut voided = Vec::new();
        for period in open {
            if period.invoice_id.is_some() && self.invoices.is_none() {
                tracing::warn!(billing_period_id = %period.id, "billing period of a canceled subscription left open: its invoice cannot be voided while invoicing is off");
                continue;
            }
            let rows = connection
                .update::<billing_period::Model>()
                .set(billing_period::Model::STATUS, "void".to_owned())
                .set(billing_period::Model::UPDATED_AT, now())
                .filter(billing_period::Model::ID.eq(period.id))
                .filter(billing_period::Model::TENANT_ID.eq(sub.tenant_id))
                .filter(billing_period::Model::STATUS.eq("open".to_owned()))
                .returning()
                .await?;
            let Some(row) = rows.into_iter().next() else {
                continue;
            };
            let event =
                events::BillingPeriodVoided { tenant_id: tenant, reference: row.reference.clone() };
            self.record_event(connection, Actor::system(), tenant, &event).await?;
            if row.invoice_id.is_some() {
                self.enqueue_void_invoice(connection, row.id).await?;
            }
            voided.push(row.id);
        }
        Ok(voided)
    }

    /// Thuê bao của khách `tenant` vừa bị huỷ: tự xin một lượt xuất dữ liệu để khách tải về (lỗi chỉ
    /// ghi log — huỷ thuê bao không phụ thuộc việc xuất).
    async fn offer_export(&self, tenant: TenantId) {
        if let Some(exports) = &self.exports
            && let Err(error) =
                exports.request(Actor::system(), tenant, "subscription_canceled").await
        {
            tracing::warn!(tenant_id = %tenant, error = %error, "cannot start the data export of a canceled subscription");
        }
    }

    /// Ghi event về khách `tenant` (dưới khách nền tảng).
    pub(crate) async fn record_event<C: Executor, E: Event>(
        &self,
        connection: &C,
        actor: Actor,
        tenant: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let platform = self.databases.default_tenant();
        let subject = Some(format!("plans.subscription:{tenant}"));
        self.outbox.record(connection, &platform, actor, subject, event).await
    }

    // ---- Thanh toán tay ------------------------------------------------------------------------

    /// Nhà vận hành ghi nhận đã thu kỳ `id` (chuyển khoản đối soát tay). Thuê bao đang quá hạn hay
    /// tạm khoá thì đang dùng lại, kỳ mới bắt đầu từ kỳ đã trả (hay từ bây giờ nếu kỳ đó đã qua).
    pub(crate) async fn mark_paid(
        &self,
        actor: Actor,
        id: Uuid,
        provider_reference: String,
        paid_at: Option<Timestamp>,
        received: Option<Money>,
        payment: Option<Uuid>,
    ) -> Result<billing_period::Model, Error> {
        let at = now();
        let transaction = self.every("mark a billing period paid").begin_write().await?;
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
            .every("read a billing period")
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
        let transaction = self.every("void a billing period").begin_write().await?;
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

    /// Kỳ thanh toán của khách `tenant`, theo trang (thứ tự tạo; index
    /// `plans_billing_period_tenant_page_idx`). Không còn trần 200 dòng: duyệt bằng cursor.
    pub(crate) async fn billing_periods(
        &self,
        tenant: TenantId,
        page: &PageRequest,
    ) -> Result<Page<billing_period::Model>, Error> {
        self.control
            .tenant(tenant)
            .read()
            .find::<billing_period::Model>()
            .filter(billing_period::Model::TENANT_ID.eq(key(tenant)))
            .page(billing_period::Model::ID, page)
            .await
    }

    /// Kỳ `id` của khách `tenant` (khách khác: không có).
    pub(crate) async fn billing_period(
        &self,
        tenant: Option<TenantId>,
        id: Uuid,
    ) -> Result<billing_period::Model, Error> {
        let found = match tenant {
            // Kỳ của một khách: handle của khách đó (tự lọc khách).
            Some(tenant) => {
                self.control
                    .tenant(tenant)
                    .read()
                    .find::<billing_period::Model>()
                    .filter(billing_period::Model::ID.eq(id))
                    .one()
                    .await?
            }
            // Nhà vận hành: kỳ của bất kỳ khách nào.
            None => {
                self.every("read a billing period")
                    .read()
                    .find::<billing_period::Model>()
                    .filter(billing_period::Model::ID.eq(id))
                    .one()
                    .await?
            }
        };
        found.ok_or_else(|| billing_period_not_found(id))
    }

    /// Khoá rồi xoá hẳn khách `tenant` (thuê bao hết thời hạn lưu dữ liệu).
    async fn erase_tenant(&self, tenant: TenantId) -> Result<(), Error> {
        let Some(admin) = self.tenants.clone() else {
            return Err(Error::internal("the kernel did not provide the tenant service"));
        };
        let reason = "Subscription deleted after its retention period";
        let id = tenant.as_uuid().to_string();
        let current = match admin.get(&id).await {
            Ok(found) => found,
            // Khách đã không còn trong sổ: không còn gì để xoá.
            Err(error) if error.code() == "tenant_not_found" => return Ok(()),
            Err(error) => return Err(error),
        };
        match current.status.as_str() {
            // Lượt trước đã xoá xong nhưng chưa kịp ghi `deleted` cho thuê bao.
            "deleted" => return Ok(()),
            "suspended" => {}
            _ => self.suspend_tenant(Actor::system(), tenant, reason).await?,
        }
        let erased = admin.erase(Actor::system(), &id, reason).await?;
        tracing::warn!(tenant_id = %tenant, rows = erased.rows, files = erased.files, "subscription deleted after its retention; the tenant's data is deleted");
        Ok(())
    }

    /// Nhân sự nền tảng khoá hẳn khách `tenant` (mọi request bị từ chối, kể cả đọc; khác chỉ đọc
    /// của thuê bao tạm khoá) — qua sổ khách của kernel, có event và audit.
    pub(crate) async fn suspend_tenant(
        &self,
        actor: Actor,
        tenant: TenantId,
        reason: &str,
    ) -> Result<(), Error> {
        let Some(admin) = self.tenants.clone() else {
            return Err(Error::internal("the kernel did not provide the tenant service"));
        };
        let changes = TenantChanges::new().status("suspended").reason(reason);
        admin.update(actor, tenant.as_uuid(), changes, None).await?;
        Ok(())
    }
}

/// Một kỳ thanh toán sắp thêm.
struct NewPeriod<'a> {
    kind: &'static str,
    plan_id: Uuid,
    price_id: Option<Uuid>,
    amount: i64,
    currency: &'a str,
    start: Timestamp,
    end: Timestamp,
    due: Timestamp,
    /// Kỳ gia hạn lập lại (kỳ đã huỷ trước đó giữ mã gốc): mã thêm giá và id kỳ mới — không bao giờ trùng mã
    /// một kỳ đã huỷ (trùng thì `on_conflict_do_nothing` lặng lẽ không lập, thuê bao kẹt không có kỳ để trả).
    reissued: bool,
}

pub(crate) fn billing_period_not_found(id: Uuid) -> Error {
    Error::not_found("plans.billing_period_not_found", "There is no billing period `{id}`.")
        .with_param("id", id)
}

/// Một khoản `ledger` báo đã thu cho một kỳ được xử lý thế nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PeriodClaim {
    /// Tính vào kỳ: báo `ledger` giữ khoản.
    Counted,
    /// Không tính, cũng không tự hoàn (lý do): mở mục đối soát cho người vận hành (`report_unclaimed`).
    Review(&'static str),
    /// Không tính (lý do): hoàn qua `refund_unclaimed`.
    Unclaimed(&'static str),
}

/// `received` đủ trả `due`: cùng loại tiền và không nhỏ hơn.
pub(crate) fn covers(received: Money, due: Money) -> bool {
    received.compare(due).is_ok_and(|order| order != std::cmp::Ordering::Less)
}

pub(crate) fn billing_period_underpaid(received: Money, due: Money) -> Error {
    Error::conflict(
        "plans.billing_period_underpaid",
        "The payment of {received} {received_currency} does not cover the {due} {due_currency} due; \
         the billing period stays open.",
    )
    .with_param("received", received.minor())
    .with_param("received_currency", received.currency().code())
    .with_param("due", due.minor())
    .with_param("due_currency", due.currency().code())
}

pub(crate) fn billing_period_not_payable() -> Error {
    Error::conflict(
        "plans.billing_period_not_payable",
        "This billing period is already paid or void.",
    )
}
