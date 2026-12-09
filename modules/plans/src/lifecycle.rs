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

mod payments;
mod proration;
pub(crate) mod reminders;
mod renewals;
mod self_service;

pub(crate) use payments::PaidBy;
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
        // Danh sách quyết việc còn phải làm: đọc bản đã commit mới nhất, không bản sao đọc có thể trễ.
        let read = self.every(&crate::cross_tenant::LIFECYCLE)?.read_latest();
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
        let every = self.every(&crate::cross_tenant::LIFECYCLE)?;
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
        let platform = self.platform()?;
        let subject = Some(format!("plans.subscription:{tenant}"));
        self.outbox.record(connection, &platform, actor, subject, event).await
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
            // Bản mới nhất: kỳ vừa lập / vừa trả, và lệnh thu tiền quyết theo dòng này.
            Some(tenant) => {
                self.control
                    .tenant(tenant)
                    .read_latest()
                    .find::<billing_period::Model>()
                    .filter(billing_period::Model::ID.eq(id))
                    .one()
                    .await?
            }
            // Nhà vận hành: kỳ của bất kỳ khách nào.
            None => {
                self.every(&crate::cross_tenant::STAFF_BILLING)?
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
