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

/// Giá theo tháng (để so nâng / hạ gói), bằng `i128` cho khỏi tràn.
fn monthly(price: Option<&price::Model>) -> i128 {
    price.map_or(0, |row| {
        let months =
            if row.interval == "year" { 12 } else { 1 } * i128::from(row.interval_count.max(1));
        i128::from(row.amount_minor) / months
    })
}

/// Phần chênh lệch tỉ lệ khi nâng gói giữa kỳ: `(mới − cũ) × giây còn lại / giây của kỳ`, làm tròn
/// xuống đơn vị nhỏ nhất. Nhân trước chia sau bằng `i128`; không âm.
pub(crate) fn proration(
    old: i64,
    new: i64,
    start: Timestamp,
    end: Timestamp,
    at: Timestamp,
) -> i64 {
    let total = i128::from((end - start).as_secs().max(1));
    let left = i128::from((end - at).as_secs().clamp(0, (end - start).as_secs().max(1)));
    let difference = (i128::from(new) - i128::from(old)).max(0);
    i64::try_from(difference * left / total).unwrap_or(i64::MAX)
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
        // Vừa thành `canceled`: tự xin một lượt xuất dữ liệu cho khách tải về (A-b9). Qua đường ghi (transaction ngắn
        // chỉ đọc): trạng thái vừa ghi.
        let fresh = every.begin_write().await?;
        let status = fresh
            .find::<subscription::Model>()
            .filter(subscription::Model::TENANT_ID.eq(key(tenant)))
            .one()
            .await?
            .map(|row| row.status);
        fresh.rollback().await?;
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
        let end = period_end(start, chosen.as_ref())?;
        let charged = chosen.as_ref().is_some_and(|row| row.amount_minor > 0);
        let paid = if charged {
            let reference = period_reference(sub.id, start, "renewal");
            let found = connection
                .find::<billing_period::Model>()
                .filter(billing_period::Model::TENANT_ID.eq(sub.tenant_id))
                .filter(billing_period::Model::REFERENCE.eq(reference))
                .one()
                .await?;
            if found.is_none() {
                let window = (start, end, start);
                self.open_period(connection, &sub, "renewal", plan_id, chosen.as_ref(), window)
                    .await?;
            }
            found.is_some_and(|row| row.status == "paid")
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

    /// Mở kỳ thanh toán theo giá `chosen` (không có giá: không mở).
    async fn open_period(
        &self,
        connection: &AllTenantsTx,
        sub: &subscription::Model,
        kind: &'static str,
        plan_id: Uuid,
        chosen: Option<&price::Model>,
        (start, end, due): (Timestamp, Timestamp, Timestamp),
    ) -> Result<(), Error> {
        let Some(chosen) = chosen else {
            return Ok(());
        };
        let period = NewPeriod {
            kind,
            plan_id,
            price_id: Some(chosen.id),
            amount: chosen.amount_minor,
            currency: &chosen.amount_currency,
            start,
            end,
            due,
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
        let NewPeriod { kind, plan_id, price_id, amount, currency, start, end, due } = period;
        let at = now();
        let reference = period_reference(sub.id, start, kind);
        let period_id = Uuid::now_v7();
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
        for sub in due {
            let plan_id = sub.scheduled_plan_id.unwrap_or(sub.plan_id);
            let price_id =
                if sub.scheduled_plan_id.is_some() { sub.scheduled_price_id } else { sub.price_id };
            let Some(plan) =
                read.find::<plan::Model>().filter(plan::Model::ID.eq(plan_id)).one().await?
            else {
                continue;
            };
            if sub.current_period_end
                - Duration::from_hours(24 * (i64::from(plan.renewal_lead_days)))
                > at
            {
                continue;
            }
            let Some(chosen) = price_of(&read, price_id).await?.filter(|row| row.amount_minor > 0)
            else {
                continue;
            };
            let start = sub.current_period_end;
            let end = period_end(start, Some(&chosen))?;
            let window = (start, end, start);
            // Kỳ, job lập hoá đơn và event trong một transaction ghi ngắn (trước đây từng câu autocommit).
            let transaction = every.begin_write().await?;
            self.open_period(&transaction, &sub, "renewal", plan_id, Some(&chosen), window).await?;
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
            let (start, end) =
                if window.1 > at { window } else { (at, period_end(at, price.as_ref())?) };
            // Khách khác còn kỳ chưa trả tới hạn thì vẫn quá hạn.
            let still_due = overdue(&transaction, sub.id, at).await?;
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
    /// Đọc qua đường ghi: gọi ngay sau khi `mark_paid` thấy kỳ không còn mở, read replica có thể chưa thấy.
    pub(crate) async fn claim_closed_period(
        &self,
        id: Uuid,
        payment: Option<Uuid>,
        reference: &str,
        received: Option<Money>,
    ) -> Result<PeriodClaim, Error> {
        let fresh = self.every("read a billing period").begin_write().await?;
        let period = fresh
            .find::<billing_period::Model>()
            .filter(billing_period::Model::ID.eq(id))
            .one()
            .await?;
        fresh.rollback().await?;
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
        // Lượt thu còn chờ của kỳ (link còn hạn) thôi là "đang chờ": tiền vẫn về sau đó là tiền về muộn — `ledger` mở
        // mục `late_payment` và `plans` hoàn khoản không được tính. Sau commit, không
        // trong transaction; lỗi chỉ ghi log: đường hoàn ở trên vẫn bắt được tiền về.
        if let Some(ledger) = &self.ledger
            && let Err(error) = ledger
                .cancel_payments(&self.operator(), "plans", &id.to_string(), "period_voided")
                .await
        {
            tracing::warn!(billing_period_id = %id, code = error.code(), "pending payments of a voided period not cancelled");
        }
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
        self.every("list the billing periods of a tenant")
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
        let read = self.every("read a billing period").read();
        let mut select =
            read.find::<billing_period::Model>().filter(billing_period::Model::ID.eq(id));
        if let Some(tenant) = tenant {
            select = select.filter(billing_period::Model::TENANT_ID.eq(key(tenant)));
        }
        select.one().await?.ok_or_else(|| billing_period_not_found(id))
    }

    // ---- Khách tự đổi / huỷ / tiếp tục --------------------------------------------------------

    /// Khách đổi gói: nâng (giá theo tháng không thấp hơn) có hiệu lực ngay, kèm kỳ tỉ lệ cho phần
    /// còn lại của kỳ; hạ thì hẹn tới hết kỳ (không hoàn tiền).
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
        if !["trialing", "active"].contains(&sub.status.as_str()) {
            return Err(invalid_transition(&sub.status));
        }
        let old_price = price_of(&transaction, sub.price_id).await?;
        let before = subscription_json(&sub);
        let upgrade = monthly(new_price.as_ref()) >= monthly(old_price.as_ref());
        let email = input
            .billing_email
            .map(|email| email.trim().to_owned())
            .filter(|email| !email.is_empty());
        let new_price_id = new_price.as_ref().map(|row| row.id);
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
        // Nâng gói giữa kỳ đang tính tiền: kỳ tỉ lệ cho phần còn lại.
        if upgrade
            && sub.status == "active"
            && let Some(price) = &new_price
        {
            let old = old_price.as_ref().map_or(0, |row| row.amount_minor);
            let amount = proration(
                old,
                price.amount_minor,
                sub.current_period_start,
                sub.current_period_end,
                at,
            );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nang_goi_lap_ky_tinh_ti_le_lam_tron_xuong() {
        let start = Timestamp::from_utc(2026, 1, 1, 0, 0, 0).unwrap();
        let end = Timestamp::from_utc(2026, 1, 31, 0, 0, 0).unwrap();
        // Nửa kỳ còn lại, chênh 100 001 → 50 000 (làm tròn xuống, không 50 000,5).
        let half = start + (end - start) / 2;
        assert_eq!(proration(100_000, 200_001, start, end, half), 50_000);
        // Hết kỳ: 0; trước kỳ: cả phần chênh; hạ giá: 0 (không hoàn tiền).
        assert_eq!(proration(1, 2, start, end, end), 0);
        assert_eq!(proration(0, 300, start, end, start - Duration::from_hours(24)), 300);
        assert_eq!(proration(500, 100, start, end, half), 0);
        // Số lớn không tràn (i128).
        assert_eq!(proration(0, i64::MAX, start, end, start), i64::MAX);
    }
}
