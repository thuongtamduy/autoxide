//! Gửi tin (job `notifications.deliver`) trên từng kênh.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::mail::Mail;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::push::{
    DeviceToken, PushContent, PushDelivery, WebPushSubscription,
};
use autoxide_kernel::unstable::sms::{SmsMessage, SmsPurpose};
use serde_json::Value;
use uuid::Uuid;

use crate::api::{Category, Channel, NotificationKind, SkipReason};
use crate::entity::{DeviceToken as DeviceRow, Inbox, Message, PushSubscription};
use crate::mail_extras::EmailContent;
use crate::service::NotificationsService;
use crate::templates::Rendered;

/// `error_code` của tin chờ quá hạn lưu nên không gửi nữa.
pub(crate) const MESSAGE_EXPIRED: &str = "message_expired";

/// Mục đích mã hoá secret `auth` của đăng ký web push.
pub(crate) const PUSH_AUTH_PURPOSE: &str = "notifications.push_auth";
/// `error_code` của tin mà job gửi đã hết lượt thử (lỗi tạm thời ở lần cuối, quá giờ, worker dừng).
const ATTEMPTS_EXHAUSTED: &str = "attempts_exhausted";

/// Mục đích mã hoá token thiết bị.
pub(crate) const DEVICE_TOKEN_PURPOSE: &str = "notifications.device_token";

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

/// Độ dài tối đa của cột `provider_reference` và `error_code`, theo ký tự.
const REFERENCE_MAX: usize = 200;
const CODE_MAX: usize = 64;

/// Mã tham chiếu của nhà cung cấp như lưu ở nhật ký gửi: vừa cột thì giữ nguyên, dài hơn (web push hay trả cả một URL) thì phần
/// đầu cộng SHA-256 của cả mã — vẫn nhận ra và so được. Ghi nguyên mã dài thì PostgreSQL từ chối câu `UPDATE` SAU KHI tin đã đi:
/// job chạy lại và người nhận nhận lần nữa. Ký tự NUL (cột chữ của PostgreSQL cũng từ chối) bị bỏ.
pub(crate) fn stored_reference(raw: String) -> String {
    let clean = if raw.contains('\0') { raw.replace('\0', "") } else { raw };
    if clean.chars().count() <= REFERENCE_MAX {
        return clean;
    }
    let digest = autoxide_kernel::secret::sha256(&clean);
    let head: String = clean.chars().take(REFERENCE_MAX - digest.len() - 1).collect();
    format!("{head}#{digest}")
}

/// Mã lỗi như lưu ở nhật ký gửi (mã của module bộ nối có thể dài hơn cột).
fn stored_code(code: &str) -> String {
    code.chars().filter(|c| *c != '\0').take(CODE_MAX).collect()
}

/// Kết quả gửi một tin.
pub(crate) enum Sent {
    Done(Option<String>),
    Skipped(SkipReason),
    Failed(String),
}

impl NotificationsService {
    /// Ghi kết quả cuối của tin (chỉ khi tin còn đang chờ: chạy lại không ghi đè).
    async fn finish(&self, tenant: &TenantContext, row: &Message, sent: Sent) -> Result<(), Error> {
        let at = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<Message>()
            .set(Message::ATTEMPTS, row.attempts + 1)
            .filter(Message::ID.eq(row.id))
            .filter(Message::STATUS.eq("queued".to_owned()));
        update = match sent {
            Sent::Done(reference) => update
                .set(Message::STATUS, "sent".to_owned())
                .set(Message::SENT_AT, Some(at))
                .set(Message::PROVIDER_REFERENCE, reference.map(stored_reference)),
            Sent::Skipped(reason) => update
                .set(Message::STATUS, "skipped".to_owned())
                .set(Message::SKIP_REASON, reason.as_str().to_owned()),
            Sent::Failed(code) => {
                tracing::warn!(message_id = %row.id, channel = row.channel.as_str(), error_code = code.as_str(), "notification failed");
                update
                    .set(Message::STATUS, "failed".to_owned())
                    .set(Message::ERROR_CODE, Some(stored_code(&code)))
            }
        };
        update.exec().await?;
        transaction.commit().await
    }

    /// Hết lượt thử: tin còn `queued` thành `failed` với mã lỗi cuối.
    pub(crate) async fn give_up(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        code: &str,
    ) -> Result<(), Error> {
        tracing::warn!(message_id = %id, error_code = code, "notification failed after its last attempt");
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Message>()
            .set(Message::STATUS, "failed".to_owned())
            .set(Message::ERROR_CODE, Some(stored_code(code)))
            .filter(Message::ID.eq(id))
            .filter(Message::STATUS.eq("queued".to_owned()))
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Gửi tin `id` của khách `tenant`. Tin đã xong (gửi, bỏ, huỷ) thì không làm gì.
    pub(crate) async fn deliver(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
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
        if row.status != "queued" {
            return Ok(());
        }
        let (Some(kind), Some(channel)) = (self.kinds.get(&row.kind), Channel::parse(&row.channel))
        else {
            return self.finish(tenant, &row, Sent::Failed("kind_unknown".to_owned())).await;
        };
        // Tin chờ quá hạn lưu (worker dừng lâu): giá trị đã hay sắp bị dọn, gửi ra là một tin rỗng.
        let kept = autoxide_kernel::time::Duration::from_days(self.config.retention_days);
        if row.created_at < Timestamp::now() - kept {
            return self.finish(tenant, &row, Sent::Failed(MESSAGE_EXPIRED.to_owned())).await;
        }
        // Đồng ý có thể bị rút trong lúc tin chờ (và giữa các lần thử lại): hỏi lại ngay trước mỗi lần gửi
        // (`crate::consent`). Cũng chặn tin cũ đã lưu trước luật về bản sao.
        if !self.message_allows(tenant, &kind, &row).await? {
            tracing::info!(message_id = %row.id, kind = row.kind.as_str(), "notification skipped at sending: the recipient's consent does not count");
            return self.finish(tenant, &row, Sent::Skipped(SkipReason::NoConsent)).await;
        }
        // Người nhận tắt loại tin (hay nhóm của nó) trên kênh này trong lúc tin chờ: không gửi nữa. Tin bảo mật không theo
        // tuỳ chọn, nên vẫn gửi.
        if self.turned_off(tenant, &kind, &row).await? {
            tracing::info!(message_id = %row.id, kind = row.kind.as_str(), "notification skipped at sending: the recipient turned it off");
            return self.finish(tenant, &row, Sent::Skipped(SkipReason::PreferenceOff)).await;
        }
        // Email theo tài khoản: địa chỉ chụp lúc xếp hàng có thể đã không còn dùng được (tin chờ giờ yên lặng / mail tổng
        // hợp, tin hỏng được gửi lại, tin ghi trước luật "chỉ email đã xác minh", tài khoản đổi email hay bị khoá):
        // hỏi lại `auth` ngay trước khi gửi.
        if channel == Channel::Email && !self.account_address_usable(tenant, &row).await? {
            tracing::info!(message_id = %row.id, kind = row.kind.as_str(), "notification skipped at sending: the account's email is not usable");
            return self.finish(tenant, &row, Sent::Skipped(SkipReason::NoAddress)).await;
        }
        // SMS theo tài khoản: như email — số chụp lúc xếp hàng có thể đã bị gỡ / thay, tài khoản có thể bị khoá.
        if channel == Channel::Sms && !self.account_phone_usable(tenant, &row).await? {
            tracing::info!(message_id = %row.id, kind = row.kind.as_str(), "notification skipped at sending: the account's phone number is not usable");
            return self.finish(tenant, &row, Sent::Skipped(SkipReason::NoAddress)).await;
        }
        // Email gửi tay: nội dung đã chụp lúc nhận yêu cầu, không dựng lại từ mẫu (`crate::manual_email`).
        let result = if channel == Channel::Email && row.mail_extras.is_some() {
            self.send_manual_email(tenant, &row).await
        } else {
            let rendered = self.render(tenant, &kind, &row).await?;
            if rendered.fallback {
                self.mark_fallback(tenant, row.id).await?;
            }
            match channel {
                Channel::Email => self.send_email(tenant, &kind, &row, &rendered).await,
                Channel::Sms => self.send_sms(&row, &rendered, tenant).await,
                Channel::WebPush => self.send_web_push(tenant, &row, &rendered).await,
                Channel::MobilePush => self.send_mobile_push(tenant, &row, &rendered).await,
                Channel::InApp => self.send_in_app(tenant, &kind, &row, &rendered).await,
            }
        };
        match result {
            Ok(sent) => self.finish(tenant, &row, sent).await,
            // Khách chưa cấu hình tài khoản nhà cung cấp của kênh: như kênh chưa bật,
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

    /// Người nhận tin `row` (loại `kind`) đã tắt loại đó trên kênh của tin. Tin bảo mật và tin tới địa chỉ thô: không bao giờ.
    async fn turned_off(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        row: &Message,
    ) -> Result<bool, Error> {
        let Some(user) = row.user_id.filter(|_| kind.category != Category::Security) else {
            return Ok(false);
        };
        Ok(self.preferences_for(tenant, user, kind).await?.get(&row.channel) == Some(&false))
    }

    /// Địa chỉ của tin gửi theo tài khoản (`user_id`) còn là email đã xác minh của tài khoản đang hoạt động đó. Tin
    /// tới địa chỉ thô (không `user_id`) và máy chủ không có `auth` thì không có gì để hỏi lại: `true`.
    async fn account_address_usable(
        &self,
        tenant: &TenantContext,
        row: &Message,
    ) -> Result<bool, Error> {
        let (Some(user), Some(address), Some(users)) = (row.user_id, &row.address, &self.users)
        else {
            return Ok(true);
        };
        Ok(users.find(tenant, user).await?.is_some_and(|found| {
            found.is_active() && found.email_verified_at.is_some() && found.email == *address
        }))
    }

    /// Tin SMS tới tài khoản: số đã chụp vẫn là số đã xác minh hiện tại của tài khoản còn hoạt động. Tin tới số thô
    /// (`Recipient::Phone`): luôn được.
    async fn account_phone_usable(
        &self,
        tenant: &TenantContext,
        row: &Message,
    ) -> Result<bool, Error> {
        let (Some(user), Some(address)) = (row.user_id, &row.address) else {
            return Ok(true);
        };
        let active = match &self.users {
            Some(users) => users.find(tenant, user).await?.is_some_and(|found| found.is_active()),
            None => false,
        };
        Ok(self.account_phone(tenant, user, active).await?.as_deref() == Some(address.as_str()))
    }

    /// Tiêu đề, chữ thuần (kèm link) và HTML (trong khung thương hiệu của khách) của email từ nội dung đã dựng.
    pub(crate) async fn email_content(
        &self,
        tenant: &TenantContext,
        rendered: &Rendered,
        link: Option<&str>,
        locale: &str,
    ) -> Result<EmailContent, Error> {
        let subject = rendered.title.clone();
        let mut text = rendered.body.clone();
        // Phần HTML: của khách, hay sinh từ chữ thuần; link mở thành nút bấm.
        let mut body_html =
            rendered.html.clone().unwrap_or_else(|| crate::layout::text_to_html(&rendered.body));
        let link = self.links.external(tenant, link).await?;
        if let Some(link) = link.as_deref() {
            text = format!("{text}\n\n{link}");
            if rendered.html.is_none() {
                let link = crate::layout::escape(link);
                body_html.push_str(&format!("\n<p><a href=\"{link}\">{link}</a></p>"));
            }
        }
        let brand = self.brand(tenant).await?;
        let html = crate::layout::mail_html(&brand, &subject, &body_html, locale)?;
        Ok(EmailContent { subject, text, html })
    }

    async fn send_email(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        row: &Message,
        rendered: &Rendered,
    ) -> Result<Sent, Error> {
        let Some(mailer) = &self.mailer else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        let Some(address) = &row.address else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        let content =
            self.email_content(tenant, rendered, row.link.as_deref(), &row.locale).await?;
        let mail = Mail::new(address.clone(), content.subject, content.text)
            .html(content.html)
            .dedupe_key(format!("notifications:{}", row.id));
        // Loại tin tắt được: link huỷ nhận một chạm (`crate::unsubscribe`), chỉ cho tin tới tài khoản.
        let mail = self.with_unsubscribe(tenant, kind, row.user_id, mail).await?;
        mailer.send(tenant, recipient_account(mail, row)).await?;
        Ok(Sent::Done(None))
    }

    async fn send_sms(
        &self,
        row: &Message,
        rendered: &Rendered,
        tenant: &TenantContext,
    ) -> Result<Sent, Error> {
        let Some(sender) = self.sms.for_tenant(tenant).await? else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        // Địa chỉ đã lưu ở dạng E.164 (chuẩn hoá lúc nhận tin).
        let Some(phone) =
            row.address.as_deref().and_then(|raw| crate::recipients::parse_phone(raw, None))
        else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        let receipt = sender
            .send(SmsMessage::new(
                tenant.id(),
                phone,
                rendered.short.clone(),
                SmsPurpose::Transactional,
                row.id.to_string(),
            ))
            .await?;
        Ok(Sent::Done(Some(receipt.provider_reference)))
    }

    async fn push_content(
        &self,
        tenant: &TenantContext,
        row: &Message,
        rendered: &Rendered,
    ) -> Result<PushContent, Error> {
        Ok(PushContent::new(
            rendered.title.clone(),
            rendered.short.clone(),
            self.links.external(tenant, row.link.as_deref()).await?,
            row.id.to_string(),
        ))
    }

    async fn send_web_push(
        &self,
        tenant: &TenantContext,
        row: &Message,
        rendered: &Rendered,
    ) -> Result<Sent, Error> {
        let sender = self.web_push.for_tenant(tenant).await?;
        let (Some(sender), Some(secret)) = (sender, &self.secret) else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        let Some(user) = row.user_id else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        // Gửi tới đâu: bản vừa commit (`read_latest`) — đăng ký vừa gỡ không còn nhận.
        let subscriptions = tenant
            .db()
            .read_latest()
            .find::<PushSubscription>()
            .filter(PushSubscription::USER_ID.eq(user))
            // Đăng ký mới đã giữ số dòng mỗi người trong trần (`crate::devices`): đọc hết. Dòng có từ trước khi có trần
            // thì phần mới nhất nhận.
            .order_desc(PushSubscription::CREATED_AT)
            .limit(crate::devices::MAX_DEVICES)
            .all()
            .await?;
        let content = self.push_content(tenant, row, rendered).await?;
        let sealer = secret.sealer().await?;
        // Mỗi trình duyệt gửi một lần trong một lượt; lỗi của một trình duyệt không cắt ngang lượt (không `?` sau
        // khi đã gửi được cho ai): nếu job lỗi giữa chừng rồi chạy lại, những trình duyệt đã nhận sẽ nhận lần hai.
        // Job chỉ được thử lại khi CHƯA trình duyệt nào nhận, nên lần thử lại không gửi trùng. Trình duyệt lỗi tạm
        // thời trong khi trình duyệt khác đã nhận thì lỡ tin này (như kênh đẩy di động).
        let mut reference = None;
        let mut transient = None;
        let mut permanent = None;
        for item in subscriptions {
            // Kiểm lại host lúc gửi: đăng ký lưu trước khi có danh sách, hay nhà vận hành vừa thu hẹp danh sách, không
            // được gọi nữa. Bỏ qua chứ không gỡ: nhà vận hành mở lại host thì trình duyệt đó nhận lại.
            let Some(endpoint) =
                crate::me::allowed_push_endpoint(&item.endpoint, &self.config.push_hosts)
            else {
                tracing::debug!(subscription_id = %item.id, "push subscription on a push service no longer allowed; skipped");
                continue;
            };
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
            let target = WebPushSubscription::new(endpoint, item.p256dh.clone(), auth);
            match sender.send(tenant.id(), &target, &content).await {
                Ok(PushDelivery::Sent { provider_reference }) => {
                    reference.get_or_insert(provider_reference);
                    // Chỉ là sổ sách: lỗi ở đây không được làm job chạy lại (gửi trùng cho trình duyệt vừa nhận).
                    if let Err(error) = self.touch_push_subscription(tenant, item.id).await {
                        tracing::warn!(subscription_id = %item.id, %error, "push subscription last use not recorded");
                    }
                }
                // Dịch vụ đẩy báo mất (404 / 410): gỡ đăng ký. Gỡ hỏng thì lần gửi sau gặp lại và gỡ.
                Ok(PushDelivery::Gone) => {
                    if let Err(error) = self
                        .remove_push_subscription(
                            tenant,
                            Actor::system(),
                            item.id,
                            item.user_id,
                            "gone",
                        )
                        .await
                    {
                        tracing::warn!(subscription_id = %item.id, %error, "gone push subscription not removed");
                    }
                }
                Err(error) => {
                    tracing::warn!(subscription_id = %item.id, error_code = error.code(), "web push to one browser failed");
                    if is_permanent(&error) {
                        permanent.get_or_insert(error);
                    } else {
                        transient.get_or_insert(error);
                    }
                }
            }
        }
        match (reference, transient, permanent) {
            (Some(reference), _, _) => Ok(Sent::Done(Some(reference))),
            // Chưa trình duyệt nào nhận, có lỗi tạm thời: job queue thử lại (không ai nhận trùng).
            (None, Some(error), _) => Err(error),
            // Chỉ lỗi vĩnh viễn: tin `failed`, không thử lại.
            (None, None, Some(error)) => Err(error),
            (None, None, None) => Ok(Sent::Skipped(SkipReason::NoAddress)),
        }
    }

    /// Đặt số lần lỗi liên tiếp của token thiết bị `id`; `used`: ghi cả lần dùng gần nhất (vừa gửi được).
    async fn set_device_failures(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        failures: i32,
        used: bool,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<DeviceRow>()
            .set(DeviceRow::FAILURES, failures)
            .filter(DeviceRow::ID.eq(id));
        if used {
            update = update.set(DeviceRow::LAST_USED_AT, Some(Timestamp::now()));
        }
        update.exec().await?;
        transaction.commit().await
    }

    /// Ghi lần dùng gần nhất của đăng ký web push `id`.
    async fn touch_push_subscription(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<PushSubscription>()
            .set(PushSubscription::LAST_USED_AT, Some(Timestamp::now()))
            .filter(PushSubscription::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await
    }

    async fn send_mobile_push(
        &self,
        tenant: &TenantContext,
        row: &Message,
        rendered: &Rendered,
    ) -> Result<Sent, Error> {
        let sender = self.mobile_push.for_tenant(tenant).await?;
        let (Some(sender), Some(secret)) = (sender, &self.secret) else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        let Some(user) = row.user_id else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        // Gửi tới đâu: bản vừa commit (`read_latest`) — thiết bị vừa gỡ không còn nhận.
        let devices = tenant
            .db()
            .read_latest()
            .find::<DeviceRow>()
            .filter(DeviceRow::USER_ID.eq(user))
            .order_desc(DeviceRow::CREATED_AT)
            .limit(crate::devices::MAX_DEVICES)
            .all()
            .await?;
        let content = self.push_content(tenant, row, rendered).await?;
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
            // Ghi sổ (lần dùng, đếm lỗi, gỡ token) chỉ log khi hỏng, không `?`: job lỗi sau khi đã có thiết bị nhận thì
            // chạy lại và các thiết bị đó nhận lần hai. Gỡ hỏng thì lần gửi sau gặp lại và gỡ.
            let kept = match sender.send(tenant.id(), &device, &content).await {
                Ok(PushDelivery::Sent { provider_reference }) => {
                    reference.get_or_insert(provider_reference);
                    self.set_device_failures(tenant, item.id, 0, true).await
                }
                // Nhà cung cấp báo token hết hiệu lực (gỡ app, token đổi): xoá.
                Ok(PushDelivery::Gone) => self
                    .remove_device_token(tenant, Actor::system(), item.id, item.user_id, "gone")
                    .await
                    .map(|_| ()),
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
                    .await
                    .map(|_| ())
                }
                // Lỗi tạm thời: đếm; quá giới hạn liên tiếp thì coi token là hỏng và xoá.
                Err(error) => {
                    transient.get_or_insert(error);
                    if item.failures + 1 >= MAX_DEVICE_FAILURES {
                        self.remove_device_token(
                            tenant,
                            Actor::system(),
                            item.id,
                            item.user_id,
                            "failing",
                        )
                        .await
                        .map(|_| ())
                    } else {
                        self.set_device_failures(tenant, item.id, item.failures + 1, false).await
                    }
                }
            };
            if let Err(error) = kept {
                tracing::warn!(device_id = %item.id, %error, "mobile push device bookkeeping not recorded");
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
        let item = Inbox {
            id: row.id,
            tenant_id: TenantKey::new(tenant.id()),
            user_id: user,
            kind: row.kind.clone(),
            category: kind.category.as_str().to_owned(),
            reason: row.reason.clone(),
            title: rendered.title.chars().take(300).collect(),
            body: rendered.body.clone(),
            link: row.link.clone().filter(|link| self.links.valid(link)),
            read_at: None,
            done: false,
            done_at: None,
            saved: false,
            created_at: row.created_at,
        };
        let transaction = tenant.db().begin_write().await?;
        let inserted = transaction
            .insert(item.clone())
            .on_conflict_do_nothing([Inbox::ID.key()])
            .exec()
            .await?;
        // Chạy lại (dòng đã có): không báo lần hai.
        if inserted > 0 {
            self.record_received(&transaction, tenant, &item).await?;
        }
        transaction.commit().await?;
        Ok(Sent::Done(None))
    }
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
        self.0.deliver(tenant, id).await
    }

    // Job vào dead-letter queue (hết lượt thử, quá giờ, worker dừng giữa chừng): tin thành `failed`, không nằm
    // `queued` mãi. Hook không được lỗi: chỉ ghi log.
    async fn gave_up(&self, job: &JobContext, _error: &str) {
        let Some(tenant) = &job.tenant else {
            return;
        };
        let Some(id) = job
            .payload
            .get("message_id")
            .and_then(Value::as_str)
            .and_then(|raw| raw.parse::<Uuid>().ok())
        else {
            return;
        };
        if let Err(error) = self.0.give_up(tenant, id, ATTEMPTS_EXHAUSTED).await {
            tracing::error!(message_id = %id, %error, "could not mark an undelivered notification failed");
        }
    }
}

/// Tin gửi cho một tài khoản (`user_id`) có địa chỉ lấy từ chính tài khoản đó (`service::resolve`): gắn `Mail::to_user`
/// để module `mail` đưa thư vào bản xuất dữ liệu cá nhân và xoá nó khi tài khoản bị xoá. Tin gửi tới email thô thì không
/// (thư `privacy` tới địa chỉ thô không đi đường này: `crate::private_mail`).
pub(crate) fn recipient_account(mail: Mail, row: &Message) -> Mail {
    match row.user_id {
        Some(user) => mail.to_user(user),
        None => mail,
    }
}
