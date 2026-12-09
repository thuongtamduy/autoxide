//! Mail nhắc thanh toán của kỳ còn mở (tách khỏi `lifecycle.rs` theo trách nhiệm; chỉ di chuyển code).

use super::*;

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

impl PlansService {
    /// Gửi mail nhắc cho kỳ `open`: trước hạn theo `reminder_days`, khi quá hạn, và mỗi 3 ngày
    /// trong ân hạn; ghi mốc đã gửi vào kỳ để không gửi trùng. Thuê bao chưa có email thanh toán
    /// thì bỏ qua. Trả số mail đã xếp hàng.
    ///
    /// Duyệt hết kỳ mở theo keyset trên `id` (kỳ đã nhắc mốc này không chiếm chỗ kỳ sau); xét mốc trước khi đọc gì
    /// thêm — kỳ không cần nhắc không tốn câu nào. Lỗi của một kỳ chỉ ghi log rồi sang kỳ kế.
    pub(crate) async fn run_reminders(&self, at: Timestamp) -> Result<usize, Error> {
        let Some(mailer) = self.mailer.clone() else {
            return Ok(0);
        };
        let every = self.every(&crate::cross_tenant::REMINDERS)?;
        // Danh sách quyết việc còn phải làm: đọc bản đã commit mới nhất, không bản sao đọc có thể trễ.
        let read = every.read_latest();
        let horizon = at
            + Duration::from_hours(
                24 * (i64::from(self.reminder_days.iter().copied().max().unwrap_or(0))),
            );
        let mut sent = 0;
        let mut after = Uuid::nil();
        loop {
            let open = read
                .find::<billing_period::Model>()
                .filter(billing_period::Model::STATUS.eq("open".to_owned()))
                .filter(billing_period::Model::DUE_AT.lte(horizon))
                .filter(billing_period::Model::ID.gt(after))
                .order_asc(billing_period::Model::ID)
                .limit(BATCH * 10)
                .all()
                .await?;
            let full = open.len() as u64 == BATCH * 10;
            if let Some(last) = open.last() {
                after = last.id;
            }
            for period in open {
                let Some(key) = self.reminder_due(&period, at) else {
                    continue;
                };
                let mut sent_keys: Vec<String> =
                    serde_json::from_str(&period.reminders).unwrap_or_default();
                if sent_keys.contains(&key) {
                    continue;
                }
                match self.remind(&every, mailer.as_ref(), &period, &key, &mut sent_keys).await {
                    Ok(true) => sent += 1,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(billing_period_id = %period.id, code = error.code(), error = %error, "payment reminder not sent; retried on the next run");
                    }
                }
            }
            if !full {
                break;
            }
        }
        Ok(sent)
    }

    /// Giành mốc `key` của kỳ `period` rồi gửi mail nhắc; `false` khi không có email để gửi hay lượt khác đã giành mốc.
    async fn remind(
        &self,
        every: &autoxide_kernel::db::AllTenants<'_>,
        mailer: &dyn autoxide_kernel::unstable::mail::Mailer,
        period: &billing_period::Model,
        key: &str,
        sent_keys: &mut Vec<String>,
    ) -> Result<bool, Error> {
        let read = every.read();
        let Some(sub) = read
            .find::<subscription::Model>()
            .filter(subscription::Model::TENANT_ID.eq(period.tenant_id))
            .filter(subscription::Model::ID.eq(period.subscription_id))
            .one()
            .await?
        else {
            return Ok(false);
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
            return Ok(false);
        };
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
        let tenant = self
            .open(TenantId::from_uuid(period.tenant_id.as_uuid()), &crate::cross_tenant::REMINDERS)
            .await?;
        let mail =
            template.mail(&email, &self.translations, autoxide_kernel::i18n::Language::Vi, &params);
        // Giành mốc TRƯỚC khi gửi: hai lượt chồng nhau chỉ một lượt gửi. Gửi lỗi thì trả mốc để lượt sau gửi lại.
        let Some(claimed) = claim_reminder(every, period, key).await? else {
            return Ok(false);
        };
        if let Err(error) = mailer.send(&tenant, mail).await {
            set_reminders(every, period, &claimed, &period.reminders).await?;
            return Err(error);
        }
        sent_keys.push(key.to_owned());
        Ok(true)
    }
}

/// Ghi mốc `key` vào kỳ `period` nếu kỳ còn mở và cột mốc còn đúng như lúc đọc (`period.reminders`): giá trị mới khi
/// giành được, `None` khi kỳ đã trả / huỷ hay lượt khác đã đổi mốc trước (UPDATE có điều kiện, trong transaction ghi
/// ngắn, ngoài lúc gửi mail).
pub(crate) async fn claim_reminder(
    every: &autoxide_kernel::db::AllTenants<'_>,
    period: &billing_period::Model,
    key: &str,
) -> Result<Option<String>, Error> {
    let mut keys: Vec<String> = serde_json::from_str(&period.reminders).unwrap_or_default();
    if keys.iter().any(|known| known == key) {
        return Ok(None);
    }
    keys.push(key.to_owned());
    let claimed = serde_json::to_string(&keys).map_err(Error::internal)?;
    let changed = set_reminders(every, period, &period.reminders, &claimed).await?;
    Ok((changed == 1).then_some(claimed))
}

/// Đổi cột mốc của kỳ `period` từ `from` sang `to` (chỉ khi còn là `from` và kỳ còn mở); số dòng đã đổi.
async fn set_reminders(
    every: &autoxide_kernel::db::AllTenants<'_>,
    period: &billing_period::Model,
    from: &str,
    to: &str,
) -> Result<u64, Error> {
    let transaction = every.begin_write().await?;
    let changed = transaction
        .update::<billing_period::Model>()
        .set(billing_period::Model::REMINDERS, to.to_owned())
        .set(billing_period::Model::UPDATED_AT, now())
        .filter(billing_period::Model::ID.eq(period.id))
        .filter(billing_period::Model::TENANT_ID.eq(period.tenant_id))
        .filter(billing_period::Model::REMINDERS.eq(from.to_owned()))
        // Kỳ vừa trả / huỷ sau khi lượt nhắc đọc danh sách: không giành mốc, không gửi.
        .filter(billing_period::Model::STATUS.eq("open".to_owned()))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(changed)
}

impl PlansService {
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
}
