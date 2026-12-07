//! Gửi tin (job `notifications.deliver`), khung giờ gửi tin quảng cáo, nhãn quảng cáo và huỷ tin quảng cáo khi
//! người nhận rút đồng ý.
//!
//! Căn cứ (cần đối chiếu văn bản gốc / người có chuyên môn pháp lý): NĐ 91/2020/NĐ-CP về chống tin
//! nhắn rác, thư điện tử rác, cuộc gọi rác — tin quảng cáo chỉ gửi khi người nhận đã đồng ý trước,
//! trong khung giờ cho phép, có nhãn quảng cáo và cách từ chối nhận. Khung giờ và nhãn là quy tắc có
//! ngày hiệu lực của `compliance` (`notifications.send_windows`, `notifications.marketing_labels`),
//! không viết cứng.

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::job::{EnqueueOptions, JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::{Mail, MailTemplate};
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::push::{
    DeviceToken, PushContent, PushDelivery, WebPushSubscription,
};
use autoxide_kernel::unstable::sms::{SmsMessage, SmsPurpose};
use autoxide_kernel::unstable::zns::ZnsMessage;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Category, Channel, NotificationKind, SkipReason};
use crate::entity::{DeviceToken as DeviceRow, Inbox, Message, PushSubscription};
use crate::service::{DEFAULT_COUNTRY_CODE, Deliver, NotificationsService, consent_subject, now};
use crate::templates::Rendered;

/// Quy tắc khung giờ gửi tin quảng cáo.
pub(crate) const SEND_WINDOWS: &str = "notifications.send_windows";
/// Quy tắc nhãn quảng cáo.
pub(crate) const MARKETING_LABELS: &str = "notifications.marketing_labels";
/// Mục đích mã hoá secret `auth` của đăng ký web push.
pub(crate) const PUSH_AUTH_PURPOSE: &str = "notifications.push_auth";
/// Mục đích mã hoá token thiết bị.
pub(crate) const DEVICE_TOKEN_PURPOSE: &str = "notifications.device_token";

/// Chân thư quảng cáo: link rút đồng ý. Bộ dựng tự chèn, mẫu không gỡ được.
pub(crate) const UNSUBSCRIBE_FOOTER: MailTemplate = MailTemplate::new(
    "notifications.mail.unsubscribe_footer",
    "Unsubscribe",
    "You get this advertising because you agreed to it. You may refuse all advertising from us at any time: open {url}",
);

/// Dòng từ chối mặc định cuối SMS quảng cáo (khi khách chưa đặt `notifications.sms.opt_out_text`).
pub(crate) const SMS_OPT_OUT: MailTemplate =
    MailTemplate::new("notifications.sms.opt_out", "Opt out", "Opt out: {url}");

/// Độ dài SMS quảng cáo tối đa (ký tự) tính cả nhãn và dòng từ chối: vài tin ghép nối, như mẫu SMS của khách.
const SMS_MAX_CHARS: usize = autoxide_kernel::unstable::sms::SMS_TEMPLATE_MAX;

/// Số lần gửi lỗi tạm thời liên tiếp tới một thiết bị trước khi xoá token.
const MAX_DEVICE_FAILURES: i32 = 10;

/// Lỗi vĩnh viễn của nhà cung cấp (địa chỉ / token sai, bị chặn): không thử lại.
/// Mã lỗi của bộ nối khi khách chưa nhập tài khoản nhà cung cấp (`autoxide_kernel::unstable::provider`).
const NOT_CONFIGURED: &str = "provider.not_configured";

fn is_permanent(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Validation | ErrorKind::BadRequest | ErrorKind::NotFound | ErrorKind::Forbidden
    )
}

/// Tin quảng cáo chưa gửi được trong khung giờ sau chừng này giờ thì bỏ.
const QUIET_HOURS_LIMIT_HOURS: i64 = 24;

/// Trạng thái của tin còn chờ gửi.
fn pending() -> [String; 2] {
    ["queued".to_owned(), "deferred".to_owned()]
}

/// Kết quả gửi một tin.
enum Sent {
    Done(Option<String>),
    Skipped(SkipReason),
    Failed(String),
}

/// `HH:MM` → số phút trong ngày.
fn minutes(raw: &str) -> Option<i64> {
    let (hours, mins) = raw.split_once(':')?;
    let (hours, mins) = (hours.parse::<i64>().ok()?, mins.parse::<i64>().ok()?);
    ((0..24).contains(&hours) && (0..60).contains(&mins)).then_some(hours * 60 + mins)
}

/// Khoá kênh trong quy tắc (`email`, `sms`, `zns`, `push`); in-app không có khung giờ.
fn rule_channel(channel: Channel) -> Option<&'static str> {
    match channel {
        Channel::InApp => None,
        other => Some(other.consent_channel()),
    }
}

/// Lúc khung giờ mở lại, nếu `at` đang ngoài khung `window` (`{"from": "07:00", "to": "22:00"}`)
/// theo giờ địa phương lệch `offset` phút. `None`: đang trong khung, hay không có khung.
pub(crate) fn next_opening(window: &Value, offset: i64, at: Timestamp) -> Option<Timestamp> {
    let from = minutes(window.get("from")?.as_str()?)?;
    let to = minutes(window.get("to")?.as_str()?)?;
    let local = at + Duration::from_mins(offset);
    let now_minutes = local.as_unix_seconds().rem_euclid(86_400) / 60;
    let inside = if from <= to {
        (from..to).contains(&now_minutes)
    } else {
        // Khung qua nửa đêm (vd 20:00–06:00).
        now_minutes >= from || now_minutes < to
    };
    if inside {
        return None;
    }
    let midnight = local.date_utc().start_of_day_utc();
    let mut opening = midnight + Duration::from_mins(from);
    if opening <= local {
        opening = opening + Duration::from_hours(24);
    }
    Some(opening - Duration::from_mins(offset))
}

impl NotificationsService {
    /// Thân quy tắc `key` đang hiệu lực cho khách (không có `compliance` hay quy tắc: `None`).
    pub(crate) async fn rule(
        &self,
        tenant: &TenantContext,
        key: &str,
        at: Timestamp,
    ) -> Result<Option<Value>, Error> {
        let Some(rules) = &self.rules else {
            return Ok(None);
        };
        Ok(rules.effective(tenant.id(), key, at).await?.map(|rule| rule.body))
    }

    /// Lúc mở khung giờ kế tiếp cho tin quảng cáo trên `channel`, nếu `at` đang ngoài khung.
    async fn marketing_window(
        &self,
        tenant: &TenantContext,
        channel: Channel,
        at: Timestamp,
    ) -> Result<Option<Timestamp>, Error> {
        let (Some(key), Some(body)) =
            (rule_channel(channel), self.rule(tenant, SEND_WINDOWS, at).await?)
        else {
            return Ok(None);
        };
        let offset = body.get("utc_offset_minutes").and_then(Value::as_i64).unwrap_or(0);
        Ok(body
            .get("marketing")
            .and_then(|marketing| marketing.get(key))
            .filter(|window| !window.is_null())
            .and_then(|window| next_opening(window, offset, at)))
    }

    /// Nhãn quảng cáo của kênh: (`prefix` cho tin ngắn / đẩy, `subject_prefix` cho email).
    async fn marketing_label(
        &self,
        tenant: &TenantContext,
        channel: Channel,
        at: Timestamp,
    ) -> Result<String, Error> {
        let Some(key) = rule_channel(channel) else {
            return Ok(String::new());
        };
        let field = if channel == Channel::Email { "subject_prefix" } else { "prefix" };
        Ok(self
            .rule(tenant, MARKETING_LABELS, at)
            .await?
            .and_then(|body| body.get(key)?.get(field)?.as_str().map(str::to_owned))
            .unwrap_or_default())
    }

    /// Link huỷ nhận của tin `row`: ghi dấu vết của token vào tin rồi dựng URL trang huỷ nhận của khách. `None` khi
    /// khách (hay máy chủ) chưa đặt trang huỷ nhận.
    async fn unsubscribe_url(
        &self,
        tenant: &TenantContext,
        row: &Message,
    ) -> Result<Option<String>, Error> {
        let page = self
            .links
            .link(tenant, &crate::config::UNSUBSCRIBE_LINK, self.config.unsubscribe_url.as_deref())
            .await?;
        let Some(page) = page else {
            return Ok(None);
        };
        // Token suy ra từ khoá bí mật và ID tin (HMAC): mỗi lần thử gửi lại của cùng tin ra đúng token đó. Token
        // ngẫu nhiên mới mỗi lần sẽ đè dấu vết của lần trước, trong khi thư đã đi (bộ gửi chống trùng giữ thân thư
        // đầu tiên) mang token cũ — link huỷ nhận trong thư thật thành vô hiệu.
        let raw = match &self.secret {
            Some(secret) => {
                let key = secret
                    .derive_for(tenant.id(), &format!("notifications.unsubscribe\0{}", row.id))
                    .await?;
                key.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
            }
            None => autoxide_kernel::secret::random_token(32)?,
        };
        let hash = autoxide_kernel::secret::sha256(&raw);
        if row.unsubscribe_token_hash.as_deref() != Some(hash.as_str()) {
            let transaction = tenant.db().begin_write().await?;
            transaction
                .update::<Message>()
                .set(Message::UNSUBSCRIBE_TOKEN_HASH, Some(hash))
                .filter(Message::ID.eq(row.id))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        let token = autoxide_kernel::unstable::tenancy::link_token(tenant, &raw);
        Ok(Some(page.replace("{token}", &token)))
    }

    /// Dòng hướng dẫn từ chối cuối SMS quảng cáo (NĐ 91/2020 Điều 16 khoản 1): chữ khách đặt, thiếu thì link huỷ
    /// nhận. `None` khi không có cả hai: không gửi.
    async fn sms_opt_out(
        &self,
        tenant: &TenantContext,
        row: &Message,
    ) -> Result<Option<String>, Error> {
        if let Some(settings) = &self.settings
            && let Some(text) = autoxide_kernel::tenancy::parsed_setting(
                settings.as_ref(),
                tenant,
                &crate::config::SMS_OPT_OUT_TEXT,
                crate::config::sms_opt_out_text,
            )
            .await?
        {
            return Ok(Some(text));
        }
        let Some(url) = self.unsubscribe_url(tenant, row).await? else {
            return Ok(None);
        };
        let language = Language::from_tag(&row.locale).unwrap_or(Language::En);
        let line = SMS_OPT_OUT.render(&self.translations, language, &[("url", url.as_str())]);
        Ok(Some(line.text))
    }

    /// Ghi kết quả cuối của tin (chỉ khi tin còn đang chờ: chạy lại không ghi đè).
    async fn finish(&self, tenant: &TenantContext, row: &Message, sent: Sent) -> Result<(), Error> {
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<Message>()
            .set(Message::ATTEMPTS, row.attempts + 1)
            .filter(Message::ID.eq(row.id))
            .filter(Message::STATUS.is_in(pending()));
        update = match sent {
            Sent::Done(reference) => update
                .set(Message::STATUS, "sent".to_owned())
                .set(Message::SENT_AT, Some(at))
                .set(Message::PROVIDER_REFERENCE, reference),
            Sent::Skipped(reason) => update
                .set(Message::STATUS, "skipped".to_owned())
                .set(Message::SKIP_REASON, reason.as_str().to_owned()),
            Sent::Failed(code) => {
                tracing::warn!(message_id = %row.id, channel = row.channel.as_str(), error_code = code.as_str(), "notification failed");
                update
                    .set(Message::STATUS, "failed".to_owned())
                    .set(Message::ERROR_CODE, Some(code))
            }
        };
        update.exec().await?;
        transaction.commit().await
    }

    /// Gửi tin `id` của khách `tenant` lúc `at`. Tin đã xong (gửi, bỏ, huỷ) thì không làm gì.
    pub(crate) async fn deliver(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        at: Timestamp,
    ) -> Result<(), Error> {
        // Đọc trên kết nối ghi (transaction ngắn): tin vừa ghi luôn thấy, kể cả khi có bản sao chỉ đọc.
        let row = {
            let transaction = tenant.db().begin_write().await?;
            let row = transaction.find::<Message>().filter(Message::ID.eq(id)).one().await?;
            transaction.commit().await?;
            row
        };
        let Some(row) = row else {
            return Ok(());
        };
        if !["queued", "deferred"].contains(&row.status.as_str()) {
            return Ok(());
        }
        let (Some(kind), Some(channel)) = (self.kinds.get(&row.kind), Channel::parse(&row.channel))
        else {
            return self.finish(tenant, &row, Sent::Failed("kind_unknown".to_owned())).await;
        };
        let marketing = kind.category == Category::Marketing;
        if marketing {
            // Kiểm lại đồng ý ngay trước khi gọi nhà cung cấp: người nhận có thể vừa rút.
            let subject = consent_subject(row.user_id, channel, row.address.as_deref());
            if !self.consented(tenant, &row.purpose, channel, subject).await? {
                return self
                    .finish(tenant, &row, Sent::Skipped(SkipReason::ConsentWithdrawn))
                    .await;
            }
            if let Some(opening) = self.marketing_window(tenant, channel, at).await? {
                return self.defer(tenant, &row, opening, SkipReason::QuietHoursExpired).await;
            }
            // Trần tin quảng cáo 24 giờ tới một địa chỉ, đếm chung với `newsletter`: đủ thì hoãn tới khi có chỗ trống.
            if let Some(retry_at) = self.reserve_marketing(tenant, channel, &row, at).await? {
                return self.defer(tenant, &row, retry_at, SkipReason::MarketingLimit).await;
            }
        }
        let rendered = self.render(tenant, &kind, &row).await?;
        if rendered.fallback {
            self.mark_fallback(tenant, row.id).await?;
        }
        let result = match channel {
            Channel::Email => self.send_email(tenant, &kind, &row, &rendered, at).await,
            Channel::Sms => self.send_sms(tenant, &kind, &row, &rendered, at).await,
            Channel::Zns => self.send_zns(tenant, &row).await,
            Channel::WebPush => self.send_web_push(tenant, &kind, &row, &rendered, at).await,
            Channel::MobilePush => self.send_mobile_push(tenant, &kind, &row, &rendered, at).await,
            Channel::InApp => self.send_in_app(tenant, &kind, &row, &rendered).await,
        };
        // Không gửi được: trả chỗ đã đếm (lỗi tạm thời thì giữ — job thử lại cùng khoá, không đếm hai lần).
        let sent_or_retried = matches!(&result, Ok(Sent::Done(_)))
            || matches!(&result, Err(error) if error.code() != NOT_CONFIGURED && !is_permanent(error));
        if marketing && !sent_or_retried {
            self.release_marketing(tenant, &row).await?;
        }
        match result {
            Ok(sent) => self.finish(tenant, &row, sent).await,
            // Khách chưa cấu hình tài khoản nhà cung cấp của kênh (bước 70 P8): như kênh chưa bật,
            // không phải lỗi và không thử lại.
            Err(error) if error.code() == NOT_CONFIGURED => {
                self.finish(tenant, &row, Sent::Skipped(SkipReason::ChannelDisabled)).await
            }
            // Lỗi vĩnh viễn (địa chỉ sai, bị chặn, mẫu chưa duyệt): không thử lại.
            Err(error) if is_permanent(&error) => {
                self.finish(tenant, &row, Sent::Failed(error.code().to_owned())).await
            }
            // Lỗi tạm thời: job queue thử lại với backoff.
            Err(error) => {
                let transaction = tenant.db().begin_write().await?;
                transaction
                    .update::<Message>()
                    .set(Message::ATTEMPTS, row.attempts + 1)
                    .filter(Message::ID.eq(row.id))
                    .exec()
                    .await?;
                transaction.commit().await?;
                Err(error)
            }
        }
    }

    /// Khoá đếm tin quảng cáo của tin `row` ở sổ chung.
    fn marketing_reference(row: &Message) -> String {
        format!("notifications:{}", row.id)
    }

    /// Đếm tin quảng cáo `row` vào trần 24 giờ của địa chỉ nhận. `Some(lúc)`: đã đủ trần, có chỗ trống lúc đó.
    /// Không có `compliance`, kênh không có trần, hay tin không có địa chỉ (in-app, đẩy): không đếm.
    async fn reserve_marketing(
        &self,
        tenant: &TenantContext,
        channel: Channel,
        row: &Message,
        at: Timestamp,
    ) -> Result<Option<Timestamp>, Error> {
        let (Some(limits), Some(key), Some(address)) =
            (&self.marketing_limits, rule_channel(channel), row.address.as_deref())
        else {
            return Ok(None);
        };
        if !matches!(channel, Channel::Email | Channel::Sms | Channel::Zns) {
            return Ok(None);
        }
        let reference = Self::marketing_reference(row);
        Ok(match limits.reserve(tenant.id(), key, address, &reference, at).await? {
            autoxide_compliance::api::MarketingAllowance::LimitReached { retry_at } => {
                Some(retry_at)
            }
            _ => None,
        })
    }

    async fn release_marketing(&self, tenant: &TenantContext, row: &Message) -> Result<(), Error> {
        if let Some(limits) = &self.marketing_limits {
            limits.release(tenant.id(), &Self::marketing_reference(row)).await?;
        }
        Ok(())
    }

    /// Chưa gửi được lúc này (ngoài khung giờ, đủ trần trong ngày): hoãn tới `opening`; quá 24 giờ kể từ lúc tạo thì
    /// bỏ với lý do `expired`.
    async fn defer(
        &self,
        tenant: &TenantContext,
        row: &Message,
        opening: Timestamp,
        expired: SkipReason,
    ) -> Result<(), Error> {
        if opening > row.created_at + Duration::from_hours(QUIET_HOURS_LIMIT_HOURS) {
            return self.finish(tenant, row, Sent::Skipped(expired)).await;
        }
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Message>()
            .set(Message::STATUS, "deferred".to_owned())
            .set(Message::NOT_BEFORE, Some(opening))
            .filter(Message::ID.eq(row.id))
            .filter(Message::STATUS.is_in(pending()))
            .exec()
            .await?;
        self.jobs
            .enqueue(
                &transaction,
                tenant,
                &Deliver { message_id: row.id },
                EnqueueOptions::default().run_at(opening).unique_key(format!(
                    "deliver:{}:{}",
                    row.id,
                    opening.as_unix_seconds()
                )),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn send_email(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        row: &Message,
        rendered: &Rendered,
        at: Timestamp,
    ) -> Result<Sent, Error> {
        let Some(mailer) = &self.mailer else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        let Some(address) = &row.address else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        let mut subject = rendered.title.clone();
        let mut text = rendered.body.clone();
        // Phần HTML: của khách, hay sinh từ chữ thuần; link mở thành nút bấm.
        let mut body_html =
            rendered.html.clone().unwrap_or_else(|| crate::layout::text_to_html(&rendered.body));
        if let Some(link) = &row.link {
            text = format!("{text}\n\n{link}");
            if rendered.html.is_none() {
                let link = crate::layout::escape(link);
                body_html.push_str(&format!("\n<p><a href=\"{link}\">{link}</a></p>"));
            }
        }
        let mut headers = Vec::new();
        let mut footer_html = None;
        if kind.category == Category::Marketing {
            let Some(url) = self.unsubscribe_url(tenant, row).await? else {
                return Ok(Sent::Failed("unsubscribe_url_missing".to_owned()));
            };
            let language = Language::from_tag(&row.locale).unwrap_or(Language::En);
            let footer =
                UNSUBSCRIBE_FOOTER.render(&self.translations, language, &[("url", url.as_str())]);
            subject =
                format!("{}{subject}", self.marketing_label(tenant, Channel::Email, at).await?);
            text = format!("{text}\n\n--\n{}", footer.text);
            footer_html = self.unsubscribe_footer_html(kind, &row.locale, Some(&url));
            headers.push(("List-Unsubscribe".to_owned(), format!("<{url}>")));
        }
        let brand = self.brand(tenant).await?;
        let html = crate::layout::mail_html(&brand, &subject, &body_html, footer_html.as_deref())?;
        let mut mail = Mail::new(address.clone(), subject, text)
            .html(html)
            .dedupe_key(format!("notifications:{}", row.id));
        for (name, value) in headers {
            mail = mail.header(name, value);
        }
        mailer.send(tenant, mail).await?;
        Ok(Sent::Done(None))
    }

    async fn send_sms(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        row: &Message,
        rendered: &Rendered,
        at: Timestamp,
    ) -> Result<Sent, Error> {
        let Some(sender) = &self.sms else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        let Some(phone) =
            row.address.as_deref().and_then(|raw| PhoneNumber::parse(raw, DEFAULT_COUNTRY_CODE))
        else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        let (purpose, label) = match kind.category {
            Category::Marketing => {
                (SmsPurpose::Marketing, self.marketing_label(tenant, Channel::Sms, at).await?)
            }
            _ => (SmsPurpose::Transactional, String::new()),
        };
        let text = if kind.category == Category::Marketing {
            // SMS quảng cáo luôn kết bằng hướng dẫn từ chối; thiếu thì chặn gửi (không gửi tin vi phạm).
            let Some(opt_out) = self.sms_opt_out(tenant, row).await? else {
                return Ok(Sent::Failed("opt_out_missing".to_owned()));
            };
            fit_sms(&label, &rendered.short, &opt_out)
        } else {
            format!("{label}{}", rendered.short)
        };
        let receipt = sender
            .send(SmsMessage::new(tenant.id(), phone, text, purpose, row.id.to_string()))
            .await?;
        Ok(Sent::Done(Some(receipt.provider_reference)))
    }

    async fn send_zns(&self, tenant: &TenantContext, row: &Message) -> Result<Sent, Error> {
        let Some(sender) = &self.zns else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        let Some(phone) =
            row.address.as_deref().and_then(|raw| PhoneNumber::parse(raw, DEFAULT_COUNTRY_CODE))
        else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        // Mã mẫu ZNS do khách đăng ký với Zalo: ở mẫu khách tự soạn đang dùng.
        let chosen = self
            .live_content(tenant, &row.kind, Channel::Zns.as_str(), &row.locale)
            .await?
            .and_then(|content| content.zns_template_id);
        let Some(template_id) = chosen else {
            return Ok(Sent::Failed("zns_template_missing".to_owned()));
        };
        let params: Value = serde_json::from_str(&row.params).unwrap_or_else(|_| json!({}));
        let reference = sender
            .send(ZnsMessage::new(tenant.id(), phone, template_id, params, row.id.to_string()))
            .await?;
        Ok(Sent::Done(Some(reference)))
    }

    async fn push_content(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        channel: Channel,
        row: &Message,
        rendered: &Rendered,
        at: Timestamp,
    ) -> Result<PushContent, Error> {
        let label = if kind.category == Category::Marketing {
            self.marketing_label(tenant, channel, at).await?
        } else {
            String::new()
        };
        Ok(PushContent::new(
            format!("{label}{}", rendered.title),
            rendered.short.clone(),
            row.link.clone(),
            row.id.to_string(),
        ))
    }

    async fn send_web_push(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        row: &Message,
        rendered: &Rendered,
        at: Timestamp,
    ) -> Result<Sent, Error> {
        let (Some(sender), Some(secret)) = (&self.web_push, &self.secret) else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        let Some(user) = row.user_id else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        let subscriptions = tenant
            .db()
            .read()
            .find::<PushSubscription>()
            .filter(PushSubscription::USER_ID.eq(user))
            .limit(20)
            .all()
            .await?;
        let content = self.push_content(tenant, kind, Channel::WebPush, row, rendered, at).await?;
        let sealer = secret.sealer().await?;
        let mut reference = None;
        for item in subscriptions {
            // Một dòng không mở được (sửa tay, chép từ khách khác) chỉ bỏ qua thiết bị đó, không chặn cả lượt gửi.
            let auth = match sealer.open(
                tenant.id(),
                PUSH_AUTH_PURPOSE,
                &item.id.to_string(),
                &item.auth_secret,
            ) {
                Ok(auth) => auth,
                Err(error) => {
                    tracing::warn!(subscription_id = %item.id, %error, "push subscription secret cannot be opened; skipped");
                    continue;
                }
            };
            let auth = String::from_utf8_lossy(&auth).into_owned();
            let target = WebPushSubscription::new(item.endpoint.clone(), item.p256dh.clone(), auth);
            match sender.send(tenant.id(), &target, &content).await? {
                PushDelivery::Sent { provider_reference } => {
                    reference.get_or_insert(provider_reference);
                    let transaction = tenant.db().begin_write().await?;
                    transaction
                        .update::<PushSubscription>()
                        .set(PushSubscription::LAST_USED_AT, Some(now()))
                        .filter(PushSubscription::ID.eq(item.id))
                        .exec()
                        .await?;
                    transaction.commit().await?;
                }
                PushDelivery::Gone => {
                    self.remove_push_subscription(
                        tenant,
                        Actor::system(),
                        item.id,
                        item.user_id,
                        "gone",
                    )
                    .await?;
                }
            }
        }
        Ok(match reference {
            Some(reference) => Sent::Done(Some(reference)),
            None => Sent::Skipped(SkipReason::NoAddress),
        })
    }

    async fn send_mobile_push(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        row: &Message,
        rendered: &Rendered,
        at: Timestamp,
    ) -> Result<Sent, Error> {
        let (Some(sender), Some(secret)) = (&self.mobile_push, &self.secret) else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        let Some(user) = row.user_id else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        let devices = tenant
            .db()
            .read()
            .find::<DeviceRow>()
            .filter(DeviceRow::USER_ID.eq(user))
            .limit(20)
            .all()
            .await?;
        let content =
            self.push_content(tenant, kind, Channel::MobilePush, row, rendered, at).await?;
        let sealer = secret.sealer().await?;
        let mut reference = None;
        let mut transient = None;
        for item in devices {
            let token = match sealer.open(
                tenant.id(),
                DEVICE_TOKEN_PURPOSE,
                &item.id.to_string(),
                &item.token,
            ) {
                Ok(token) => token,
                Err(error) => {
                    tracing::warn!(device_id = %item.id, %error, "device token cannot be opened; skipped");
                    continue;
                }
            };
            let token = String::from_utf8_lossy(&token).into_owned();
            let device = DeviceToken::new(item.platform.clone(), token, item.app_id.clone());
            match sender.send(tenant.id(), &device, &content).await {
                Ok(PushDelivery::Sent { provider_reference }) => {
                    reference.get_or_insert(provider_reference);
                    let transaction = tenant.db().begin_write().await?;
                    transaction
                        .update::<DeviceRow>()
                        .set(DeviceRow::LAST_USED_AT, Some(now()))
                        .set(DeviceRow::FAILURES, 0)
                        .filter(DeviceRow::ID.eq(item.id))
                        .exec()
                        .await?;
                    transaction.commit().await?;
                }
                // Nhà cung cấp báo token hết hiệu lực (gỡ app, token đổi): xoá.
                Ok(PushDelivery::Gone) => {
                    self.remove_device_token(
                        tenant,
                        Actor::system(),
                        item.id,
                        item.user_id,
                        "gone",
                    )
                    .await?;
                }
                // Token bị nhà cung cấp từ chối (sai dạng, sai app): xoá, không thử lại.
                Err(error) if is_permanent(&error) => {
                    tracing::info!(device_id = %item.id, error_code = error.code(), "mobile push token rejected; removed");
                    self.remove_device_token(
                        tenant,
                        Actor::system(),
                        item.id,
                        item.user_id,
                        "invalid",
                    )
                    .await?;
                }
                // Lỗi tạm thời: đếm; quá giới hạn liên tiếp thì coi token là hỏng và xoá.
                Err(error) => {
                    if item.failures + 1 >= MAX_DEVICE_FAILURES {
                        self.remove_device_token(
                            tenant,
                            Actor::system(),
                            item.id,
                            item.user_id,
                            "failing",
                        )
                        .await?;
                    } else {
                        let transaction = tenant.db().begin_write().await?;
                        transaction
                            .update::<DeviceRow>()
                            .set(DeviceRow::FAILURES, item.failures + 1)
                            .filter(DeviceRow::ID.eq(item.id))
                            .exec()
                            .await?;
                        transaction.commit().await?;
                    }
                    transient.get_or_insert(error);
                }
            }
        }
        match (reference, transient) {
            (Some(reference), _) => Ok(Sent::Done(Some(reference))),
            // Không thiết bị nào nhận và có lỗi tạm thời: để job queue thử lại.
            (None, Some(error)) => Err(error),
            (None, None) => Ok(Sent::Skipped(SkipReason::NoAddress)),
        }
    }

    async fn send_in_app(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        row: &Message,
        rendered: &Rendered,
    ) -> Result<Sent, Error> {
        let Some(user) = row.user_id else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        // ID của dòng hộp thư = ID của tin: chạy lại không tạo dòng thứ hai.
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(Inbox {
                id: row.id,
                tenant_id: TenantKey::new(tenant.id()),
                user_id: user,
                kind: row.kind.clone(),
                category: kind.category.as_str().to_owned(),
                reason: row.reason.clone(),
                title: rendered.title.chars().take(300).collect(),
                body: rendered.body.clone(),
                link: row.link.clone(),
                read_at: None,
                done: false,
                done_at: None,
                saved: false,
                created_at: row.created_at,
            })
            .on_conflict_do_nothing([Inbox::ID.key()])
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(Sent::Done(None))
    }

    /// Huỷ tin quảng cáo đang chờ của khách khi một đồng ý bị rút: mỗi tin cùng mục đích (và kênh,
    /// nếu đồng ý gắn kênh) được kiểm lại; đối tượng không còn đồng ý → `canceled`. Gọi lại vô hại.
    pub(crate) async fn cancel_withdrawn(
        &self,
        tenant: &TenantContext,
        purpose: &str,
        consent_channel: &str,
    ) -> Result<u64, Error> {
        let db = tenant.db();
        let waiting = db
            .read()
            .find::<Message>()
            .filter(Message::STATUS.is_in(pending()))
            .filter(Message::CATEGORY.eq(Category::Marketing.as_str().to_owned()))
            .filter(Message::PURPOSE.eq(purpose.to_owned()))
            .limit(1000)
            .all()
            .await?;
        let mut canceled = 0;
        for row in waiting {
            let Some(channel) = Channel::parse(&row.channel) else {
                continue;
            };
            if !consent_channel.is_empty() && channel.consent_channel() != consent_channel {
                continue;
            }
            let subject = consent_subject(row.user_id, channel, row.address.as_deref());
            if self.consented(tenant, purpose, channel, subject).await? {
                continue;
            }
            let transaction = db.begin_write().await?;
            canceled += transaction
                .update::<Message>()
                .set(Message::STATUS, "canceled".to_owned())
                .set(Message::SKIP_REASON, SkipReason::ConsentWithdrawn.as_str().to_owned())
                .filter(Message::ID.eq(row.id))
                .filter(Message::STATUS.is_in(pending()))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        if canceled > 0 {
            tracing::info!(
                canceled,
                purpose,
                "notifications canceled after a consent was withdrawn"
            );
        }
        Ok(canceled)
    }
}

/// Nhãn + nội dung + dòng từ chối trong `SMS_MAX_CHARS` ký tự: cắt nội dung (thêm `…`), không bao giờ cắt nhãn hay dòng
/// từ chối. Nhãn đứng đầu, dòng từ chối đứng cuối.
fn fit_sms(label: &str, body: &str, opt_out: &str) -> String {
    let fixed = label.chars().count() + 1 + opt_out.chars().count();
    let room = SMS_MAX_CHARS.saturating_sub(fixed);
    let body: String = if body.chars().count() <= room {
        body.to_owned()
    } else {
        body.chars().take(room.saturating_sub(1)).chain(std::iter::once('…')).collect()
    };
    format!("{label}{body} {opt_out}")
}

/// Bộ chạy job `notifications.deliver`.
pub(crate) struct DeliverJob(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for DeliverJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else {
            return Ok(());
        };
        let Some(id) =
            job.payload.get("message_id").and_then(Value::as_str).and_then(|raw| raw.parse().ok())
        else {
            return Ok(());
        };
        self.0.deliver(tenant, id, now()).await
    }
}

/// Nghe `compliance.consent_withdrawn`: huỷ tin quảng cáo đang chờ của người vừa rút đồng ý.
pub(crate) struct ConsentWithdrawnListener(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for ConsentWithdrawnListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let purpose = event.payload.get("purpose").and_then(Value::as_str).unwrap_or_default();
        let channel = event.payload.get("channel").and_then(Value::as_str).unwrap_or_default();
        if purpose.is_empty() {
            return Ok(());
        }
        self.0.cancel_withdrawn(&event.tenant, purpose, channel).await?;
        // Rồi báo đã nhận yêu cầu (một tin, không quảng cáo): chạy lại không gửi thêm.
        let consent_id = event.payload.get("consent_id").and_then(Value::as_str);
        // Event cũ chưa có `was_granted`: coi như đang đồng ý (giữ hành vi cũ).
        let was_granted = event.payload.get("was_granted").and_then(Value::as_bool).unwrap_or(true);
        match consent_id.and_then(|raw| raw.parse().ok()) {
            Some(consent_id) => {
                self.0.confirm_opt_out(&event.tenant, consent_id, purpose, was_granted).await
            }
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn sms_quang_cao_ket_bang_huong_dan_tu_choi_du_noi_dung_dai() {
        let opt_out = "Tu choi: soan TC gui 8099";
        assert_eq!(
            fit_sms("[QC] ", "Sale 10%", opt_out),
            "[QC] Sale 10% Tu choi: soan TC gui 8099"
        );
        // Nội dung quá dài bị cắt, nhãn và hướng dẫn từ chối còn nguyên, tổng không vượt giới hạn.
        let long = "x".repeat(2_000);
        let text = fit_sms("[QC] ", &long, opt_out);
        assert!(text.starts_with("[QC] x"));
        assert!(text.ends_with("… Tu choi: soan TC gui 8099"), "{text}");
        assert_eq!(text.chars().count(), SMS_MAX_CHARS);
    }

    #[test]
    fn khung_gio_theo_gio_viet_nam() {
        let window = json!({"from": "07:00", "to": "22:00"});
        // 23:30 giờ Việt Nam (16:30 UTC) → mở lại 07:00 hôm sau (00:00 UTC).
        let late = Timestamp::from_utc(2026, 11, 17, 16, 30, 0).unwrap();
        assert_eq!(
            next_opening(&window, 420, late),
            Some(Timestamp::from_utc(2026, 11, 18, 0, 0, 0).unwrap())
        );
        // 06:00 giờ Việt Nam (23:00 UTC hôm trước) → 07:00 cùng ngày.
        let early = Timestamp::from_utc(2026, 11, 16, 23, 0, 0).unwrap();
        assert_eq!(
            next_opening(&window, 420, early),
            Some(Timestamp::from_utc(2026, 11, 17, 0, 0, 0).unwrap())
        );
        // 10:00 giờ Việt Nam: trong khung.
        let inside = Timestamp::from_utc(2026, 11, 17, 3, 0, 0).unwrap();
        assert_eq!(next_opening(&window, 420, inside), None);
        // Khung qua nửa đêm.
        let night = json!({"from": "20:00", "to": "06:00"});
        assert_eq!(
            next_opening(&night, 0, Timestamp::from_utc(2026, 1, 1, 21, 0, 0).unwrap()),
            None
        );
        assert!(next_opening(&json!({"from": "x"}), 0, inside).is_none());
    }
}
