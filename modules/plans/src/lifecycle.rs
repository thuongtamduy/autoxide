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
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Actor, Event};
use autoxide_kernel::mail::MailTemplate;
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{TenantChanges, TenantId};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use serde_json::json;
use uuid::Uuid;

use crate::entity::{addon, billing_period, plan, price, subscription};
use crate::events;
use crate::service::{
    PlansService, invalid_transition, key, now, period_end, plan_not_active, plan_not_found,
    price_not_found, saved_subscription, subscription_json, subscription_not_found,
};

mod proration;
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

/// Có kỳ đầu / kỳ tỉ lệ chưa trả đã tới hạn không.
async fn overdue(
    connection: &AllTenantsTx,
    subscription: Uuid,
    at: Timestamp,
) -> Result<bool, Error> {
    connection
        .find::<billing_period::Model>()
        .filter(billing_period::Model::SUBSCRIPTION_ID.eq(subscription))
        .filter(billing_period::Model::STATUS.eq("open".to_owned()))
        .filter(billing_period::Model::KIND.is_in(["initial", "proration"].map(str::to_owned)))
        .filter(billing_period::Model::DUE_AT.lte(at))
        .exists()
        .await
}

/// Kỳ gia hạn chưa huỷ bắt đầu ở `current_period_end` của `sub` (lập sẵn trước hạn, hay lập lại sau khi
/// đổi gói). So mốc theo giây trong Rust: không so bằng timestamp trong SQL (SQLite lưu chuỗi).
async fn next_renewal<H: Handle<Access = EveryTenant>>(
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

/// Thuê bao `sub` (bản đọc) đã tới `renewal_lead_days` trước hết kỳ, kỳ kế có giá, mà chưa có kỳ gia hạn đúng giá
/// (hay đã trả): `run_renewals` cần khoá và xét lại.
async fn renewal_needed<H: Handle<Access = EveryTenant>>(
    read: &H,
    sub: &subscription::Model,
    at: Timestamp,
) -> Result<bool, Error> {
    let plan_id = sub.scheduled_plan_id.unwrap_or(sub.plan_id);
    let price_id =
        if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id };
    let Some(plan) = read.find::<plan::Model>().filter(plan::Model::ID.eq(plan_id)).one().await?
    else {
        return Ok(false);
    };
    if sub.current_period_end - Duration::from_hours(24 * (i64::from(plan.renewal_lead_days))) > at
    {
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
fn renewal_already_paid(start: Timestamp) -> Error {
    Error::conflict(
        "plans.renewal_already_paid",
        "The next period, from {start}, is already paid at the current price: change the plan once it has started.",
    )
    .with_param("start", start.to_string())
}

/// Kỳ gia hạn `found` đúng gói và giá áp cho kỳ kế (giá 0 / không giá: không kỳ nào đúng).
fn renewal_matches(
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

/// Lô thuê bao mỗi lượt job.
const BATCH: u64 = 100;

pub(crate) const REMINDER: MailTemplate = MailTemplate::new(
    "plans.mail.reminder",
    "Your subscription: {amount} {currency} due on {due}",
    "The next period of your subscription ({plan}) costs {amount} {currency} and is due on {due}. \
     Pay it before then to keep full access.",
);

pub(crate) const OVERDUE: MailTemplate = MailTemplate::new(
    "plans.mail.overdue",
    "Your subscription payment is overdue",
    "The payment of {amount} {currency} for your subscription ({plan}) was due on {due}. Until it is \
     paid your access continues for a grace period; after that the data can only be read.",
);

/// Đổi gói do chính khách yêu cầu.
#[derive(Debug, Clone)]
pub(crate) struct ChangeInput {
    pub plan_id: Uuid,
    pub price_id: Option<Uuid>,
    pub addons: Option<Vec<(Uuid, i32)>>,
    pub billing_email: Option<String>,
}

/// Mã tham chiếu của kỳ thanh toán: `plans:<subscription_id>:<period_start>:<kind>`.
fn period_reference(subscription: Uuid, start: Timestamp, kind: &str) -> String {
    format!("plans:{subscription}:{}:{kind}", start.as_unix_seconds())
}

impl PlansService {
    // ---- Job ----------------------------------------------------------------------------------

    /// Chuyển các thuê bao tới hạn tại `at` theo bảng vòng đời; trả số thuê bao đã đổi.
    pub(crate) async fn run_lifecycle(&self, at: Timestamp) -> Result<usize, Error> {
        let read = self.every("step the subscriptions of every tenant").read();
        let text = |value: &str| value.to_owned();
        // Tới hạn ở một trong bốn nhánh (`any` chỉ gom các nhánh; mỗi nhánh là AND của nó).
        let due = Cond::any()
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
            .with(subscription::Model::STATUS.eq(text("suspended")))
            .with(
                Cond::all()
                    .with(subscription::Model::STATUS.eq(text("canceled")))
                    .with(subscription::Model::DELETE_AFTER.lte(Some(at))),
            );
        let mut tenants: Vec<(TenantKey,)> = read
            .find::<subscription::Model>()
            .filter(due)
            .order_asc(subscription::Model::CURRENT_PERIOD_END)
            .limit(BATCH)
            .select((subscription::Model::TENANT_ID,))
            .all()
            .await?;
        // Kỳ đầu / tỉ lệ chưa trả tới hạn: thuê bao đang dùng thành quá hạn.
        let overdue: Vec<(TenantKey,)> = read
            .find::<billing_period::Model>()
            .filter(billing_period::Model::STATUS.eq(text("open")))
            .filter(billing_period::Model::KIND.is_in([text("initial"), text("proration")]))
            .filter(billing_period::Model::DUE_AT.lte(at))
            .limit(BATCH)
            .select((billing_period::Model::TENANT_ID,))
            .all()
            .await?;
        tenants.extend(overdue);
        tenants.sort_unstable();
        tenants.dedup();
        let mut changed = 0;
        for (tenant,) in tenants {
            if self.step(TenantId::from_uuid(tenant.as_uuid()), at).await? {
                changed += 1;
            }
        }
        Ok(changed)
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
        let changed = match sub.status.as_str() {
            "trialing" | "active" if sub.current_period_end <= at => {
                if sub.cancel_at_period_end {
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
            "trialing" | "active" if overdue(&transaction, sub.id, at).await? => {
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
        let chosen = price_of(connection, price_id).await?;
        let start = sub.current_period_end;
        let mut end = period_end(start, chosen.as_ref())?;
        let charged = chosen.as_ref().is_some_and(|row| row.amount_minor > 0);
        let paid = if charged {
            let found = self.ensure_renewal(connection, &sub, plan_id, chosen.as_ref()).await?;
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
    /// (để `renew` biết đã trả chưa); `None` khi vừa lập mới hay không cần kỳ.
    async fn ensure_renewal(
        &self,
        transaction: &AllTenantsTx,
        sub: &subscription::Model,
        plan_id: Uuid,
        price: Option<&price::Model>,
    ) -> Result<Option<billing_period::Model>, Error> {
        match next_renewal(transaction, sub).await? {
            Some(found) if found.status != "open" || renewal_matches(&found, plan_id, price) => {
                Ok(Some(found))
            }
            Some(found) => {
                self.void_renewal(transaction, sub, &found).await?;
                self.open_renewal(transaction, sub, plan_id, price, true).await?;
                Ok(None)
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
                Ok(None)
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
    async fn void_renewal(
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
        let event = events::BillingPeriodVoided(
            json!({ "tenant_id": tenant, "reference": voided.reference }),
        );
        self.record_event(transaction, Actor::system(), tenant, &event).await?;
        if voided.invoice_id.is_some() {
            self.enqueue_void_invoice(transaction, voided.id).await?;
        }
        Ok(())
    }

    /// Huỷ lượt thu còn chờ của kỳ `id` vừa huỷ (sau commit, không trong transaction): tiền vẫn về sau đó là tiền
    /// về muộn — `ledger` mở mục `late_payment` và `plans` hoàn khoản không được tính. Lỗi chỉ ghi log.
    pub(crate) async fn cancel_period_payments(&self, id: Uuid) {
        if let Some(ledger) = &self.ledger
            && let Err(error) = ledger
                .cancel_payments(&self.operator(), "plans", &id.to_string(), "period_voided")
                .await
        {
            tracing::warn!(billing_period_id = %id, code = error.code(), "pending payments of a voided period not cancelled");
        }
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
            let event = events::BillingPeriodOpened(json!({
                "tenant_id": sub.tenant_id.as_uuid(), "kind": kind, "reference": reference,
                "amount": amount.to_string(), "currency": currency, "due_at": due,
            }));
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
            let event = events::SubscriptionStatusChanged(
                json!({ "tenant_id": tenant, "from": from, "to": to }),
            );
            self.record_event(connection, Actor::system(), tenant, &event).await?;
            let event = events::EntitlementsChanged(json!({ "tenant_id": tenant }));
            self.record_event(connection, Actor::system(), tenant, &event).await?;
            tracing::info!(tenant_id = %tenant, from = %from, to, "subscription status changed");
        }
        Ok(row)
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

    /// Lập kỳ thanh toán sắp tới cho thuê bao có giá > 0 trong `renewal_lead_days` trước khi hết
    /// kỳ (không trùng). Trả số kỳ đã lập.
    pub(crate) async fn run_renewals(&self, at: Timestamp) -> Result<usize, Error> {
        let every = self.every("open renewal periods of every tenant");
        let read = every.read();
        let due = read
            .find::<subscription::Model>()
            .filter(subscription::Model::STATUS.is_in(["trialing", "active"].map(str::to_owned)))
            .filter(subscription::Model::CANCEL_AT_PERIOD_END.eq(false))
            .filter(subscription::Model::CURRENT_PERIOD_END.gt(at))
            .order_asc(subscription::Model::CURRENT_PERIOD_END)
            .limit(BATCH * 10)
            .all()
            .await?;
        let mut opened = 0;
        for candidate in due {
            // Lọc trước trên bản đọc (chưa tới `renewal_lead_days`, hay đã có kỳ đúng giá): không mở transaction ghi
            // cho thuê bao không cần gì — trên SQLite mỗi transaction ghi chặn mọi lệnh ghi khác.
            if !renewal_needed(&read, &candidate, at).await? {
                continue;
            }
            let transaction = every.begin_write().await?;
            let tenant = TenantId::from_uuid(candidate.tenant_id.as_uuid());
            let Some(sub) = lock_subscription(&transaction, tenant).await? else {
                continue;
            };
            if !["trialing", "active"].contains(&sub.status.as_str())
                || sub.cancel_at_period_end
                || sub.current_period_end <= at
            {
                continue;
            }
            let plan_id = sub.scheduled_plan_id.unwrap_or(sub.plan_id);
            let price_id =
                if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id };
            let Some(plan) =
                transaction.find::<plan::Model>().filter(plan::Model::ID.eq(plan_id)).one().await?
            else {
                continue;
            };
            if sub.current_period_end
                - Duration::from_hours(24 * (i64::from(plan.renewal_lead_days)))
                > at
            {
                continue;
            }
            let Some(chosen) =
                price_of(&transaction, price_id).await?.filter(|row| row.amount_minor > 0)
            else {
                continue;
            };
            if next_renewal(&transaction, &sub).await?.is_some_and(|found| {
                found.status != "open" || renewal_matches(&found, plan_id, Some(&chosen))
            }) {
                transaction.rollback().await?;
                continue;
            }
            // Kỳ, job lập hoá đơn và event trong một transaction ghi ngắn.
            self.ensure_renewal(&transaction, &sub, plan_id, Some(&chosen)).await?;
            transaction.commit().await?;
            opened += 1;
        }
        Ok(opened)
    }

    /// Gửi mail nhắc cho kỳ `open`: trước hạn theo `reminder_days`, khi quá hạn, và mỗi 3 ngày
    /// trong ân hạn; ghi mốc đã gửi vào kỳ để không gửi trùng. Thuê bao chưa có email thanh toán
    /// thì bỏ qua. Trả số mail đã xếp hàng.
    pub(crate) async fn run_reminders(&self, at: Timestamp) -> Result<usize, Error> {
        let Some(mailer) = self.mailer.clone() else {
            return Ok(0);
        };
        let every = self.every("send payment reminders of every tenant");
        let read = every.read();
        let open = read
            .find::<billing_period::Model>()
            .filter(billing_period::Model::STATUS.eq("open".to_owned()))
            .filter(billing_period::Model::DUE_AT.lte(
                at + Duration::from_hours(
                    24 * (i64::from(self.reminder_days.iter().copied().max().unwrap_or(0))),
                ),
            ))
            .limit(BATCH * 10)
            .all()
            .await?;
        let mut sent = 0;
        for period in open {
            let Some(sub) = read
                .find::<subscription::Model>()
                .filter(subscription::Model::ID.eq(period.subscription_id))
                .one()
                .await?
            else {
                continue;
            };
            // Email riêng của thuê bao, không có thì email của hồ sơ xuất hoá đơn.
            let email = match sub.billing_email.clone() {
                Some(email) => Some(email),
                None => self
                    .billing_profile(TenantId::from_uuid(sub.tenant_id.as_uuid()))
                    .await?
                    .map(|profile| profile.email),
            };
            let Some(email) = email else {
                continue;
            };
            let Some(key) = self.reminder_due(&period, at) else {
                continue;
            };
            let mut sent_keys: Vec<String> =
                serde_json::from_str(&period.reminders).unwrap_or_default();
            if sent_keys.contains(&key) {
                continue;
            }
            let plan_name = read
                .find::<plan::Model>()
                .filter(plan::Model::ID.eq(period.plan_id))
                .one()
                .await?
                .map_or_else(String::new, |row| row.name);
            let amount = Money::from_columns(period.amount_minor, &period.amount_currency)
                .map_or_else(|_| period.amount_minor.to_string(), |money| money.to_string());
            let due = period.due_at.format("%Y-%m-%d").to_string();
            let params = [
                ("amount", amount.as_str()),
                ("currency", period.amount_currency.as_str()),
                ("due", due.as_str()),
                ("plan", plan_name.as_str()),
            ];
            let template = if key.starts_with("before:") { REMINDER } else { OVERDUE };
            let tenant =
                self.databases.tenant(TenantId::from_uuid(period.tenant_id.as_uuid())).await?;
            let mail = template.mail(
                &email,
                &self.translations,
                autoxide_kernel::i18n::Language::Vi,
                &params,
            );
            mailer.send(&tenant, mail).await?;
            sent_keys.push(key);
            // Ghi mốc đã gửi trong transaction ghi ngắn (trước đây autocommit); gửi mail ở trên, ngoài transaction.
            let transaction = every.begin_write().await?;
            transaction
                .update::<billing_period::Model>()
                .set(
                    billing_period::Model::REMINDERS,
                    serde_json::to_string(&sent_keys).map_err(Error::internal)?,
                )
                .set(billing_period::Model::UPDATED_AT, now())
                .filter(billing_period::Model::ID.eq(period.id))
                .filter(billing_period::Model::TENANT_ID.eq(period.tenant_id))
                .exec()
                .await?;
            transaction.commit().await?;
            sent += 1;
        }
        Ok(sent)
    }

    /// Mốc nhắc của kỳ `period` tại `at`, nếu có: `before:<n>` (còn ≤ n ngày), `overdue` (vừa quá
    /// hạn), `grace:<k>` (mỗi 3 ngày quá hạn).
    fn reminder_due(&self, period: &billing_period::Model, at: Timestamp) -> Option<String> {
        if at < period.due_at {
            let left = (period.due_at - at).as_secs() / 86_400;
            return self
                .reminder_days
                .iter()
                .copied()
                .filter(|days| i64::from(*days) >= left)
                .min()
                .map(|days| format!("before:{days}"));
        }
        let late = (at - period.due_at).as_secs() / 86_400;
        if late < 3 { Some("overdue".to_owned()) } else { Some(format!("grace:{}", late / 3)) }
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
        let event = events::BillingPeriodPaid(
            json!({ "tenant_id": tenant, "reference": paid.reference, "amount": paid.amount_minor.to_string(), "currency": paid.amount_currency }),
        );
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
            // Trả kỳ tỉ lệ khi kỳ đang chạy đã hết mà kỳ kế có giá: còn nợ gia hạn — giữ nguyên trạng thái và hạn ân
            // hạn (không cho ân hạn lại từ đầu) và bảo đảm có kỳ `renewal` để trả (`past_due` không tự gia hạn).
            let next_plan = sub.scheduled_plan_id.unwrap_or(sub.plan_id);
            let next_price = price_of(
                &transaction,
                if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id },
            )
            .await?;
            let renewal_owed = paid.kind == "proration"
                && sub.current_period_end <= at
                && next_price.as_ref().is_some_and(|row| row.amount_minor > 0);
            if renewal_owed {
                self.ensure_renewal(&transaction, &sub, next_plan, next_price.as_ref()).await?;
            }
            // Còn kỳ đầu / kỳ tỉ lệ khác chưa trả tới hạn thì vẫn quá hạn.
            let still_due = renewal_owed || overdue(&transaction, sub.id, at).await?;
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

    /// Nhà vận hành huỷ kỳ `id` chưa trả (lập nhầm, miễn phí cho khách).
    pub(crate) async fn void_period(
        &self,
        actor: Actor,
        id: Uuid,
    ) -> Result<billing_period::Model, Error> {
        let transaction = self.every("void a billing period").begin_write().await?;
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
                .set(billing_period::Model::UPDATED_AT, now())
                .filter(billing_period::Model::ID.eq(id))
                .returning()
                .await?,
            id,
        )?;
        let event = events::BillingPeriodVoided(
            json!({ "tenant_id": tenant, "reference": voided.reference }),
        );
        self.record_event(&transaction, actor, tenant, &event).await?;
        if voided.invoice_id.is_some() {
            // Cùng transaction: hoá đơn của kỳ chắc chắn được xử lý (job thử lại khi lỗi).
            self.enqueue_void_invoice(&transaction, id).await?;
        }
        transaction.commit().await?;
        // Lượt thu còn chờ của kỳ (link còn hạn) thôi là "đang chờ"; đường hoàn ở trên vẫn bắt được tiền về.
        self.cancel_period_payments(id).await;
        // Hoá đơn của kỳ do job xử lý (huỷ hay điều chỉnh giảm, có thể gọi nhà cung cấp; lỗi thì thử lại): API
        // trả kỳ đã huỷ, không chờ.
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
