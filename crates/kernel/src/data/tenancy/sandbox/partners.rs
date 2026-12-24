//! Partners forced onto fake implementations in a sandbox.
//!
//! The kernel wraps EVERY implementation of a partner contract as soon as a module publishes it
//! (`StartContext::provide` / `contribute`): SMS, push notifications and mail. A call for a sandbox
//! tenant does not reach the partner: the wrapper returns a deterministic fake result (receipt code
//! `SANDBOX-…`) and records it in the fake mailbox ([`super::mailbox`]); a real tenant goes straight to the
//! original implementation. Business modules do not branch.
//!
//! Mail is a conditional exception: mail to the verified email of a staff member who may enter the sandbox
//! ([`SandboxRecipients`], published by the `auth` module) is still really sent; other recipients go to the
//! fake mailbox.
//!
//! Whether a tenant is a sandbox is looked up in the tenant registry by ID ([`DatabaseRegistry::tenant`],
//! with a TTL cache); single-tenant mode never has a sandbox so it does no lookup. In multi-tenant mode a
//! tenant missing from the registry (e.g. a leftover job of a deleted sandbox) is refused with
//! `tenant_not_found` and never reaches the real partner.
//!
//! Not wrapped: `Storage` (files stay inside the tenant's own storage).

use std::any::Any;
use std::sync::{Arc, OnceLock};

use serde_json::json;

use super::mailbox::{HeldChannel, HeldMessage, HeldReason, hold_back, hold_back_in};
use crate::error::Error;
use crate::mail::{Mail, MailRate, Mailer};
use crate::push::{
    DeviceToken, MobilePushSender, PushContent, PushDelivery, WebPushSender, WebPushSubscription,
};
use crate::sms::{SmsMessage, SmsReceipt, SmsSender};
use crate::tenancy::{DatabaseRegistry, TenancyMode, TenantContext, TenantId};

/// Prefix of every code issued by the fake implementations: never a legal basis at a real tenant.
pub const SANDBOX_PREFIX: &str = "SANDBOX-";

/// Who receives real mail from a sandbox: the verified email of staff of the source tenant who may enter the
/// sandbox. The `auth` module publishes it with `context.provide::<dyn SandboxRecipients>(…)`; if nobody
/// publishes it, all sandbox mail goes to the fake mailbox.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait SandboxRecipients: Send + Sync {
    /// `email` (normalized to lowercase, no display name) receives mail from sandbox `sandbox`.
    async fn allowed(&self, sandbox: &TenantContext, email: &str) -> Result<bool, Error>;
}

/// Decides "is this tenant a sandbox" for the wrappers. Cheap to clone.
#[derive(Clone)]
pub(crate) struct PartnerGuard(Arc<GuardInner>);

struct GuardInner {
    registry: DatabaseRegistry,
    recipients: OnceLock<Option<Arc<dyn SandboxRecipients>>>,
}

impl PartnerGuard {
    pub(crate) fn new(registry: DatabaseRegistry) -> Self {
        PartnerGuard(Arc::new(GuardInner { registry, recipients: OnceLock::new() }))
    }

    /// Fills in the publisher of [`SandboxRecipients`] after every module has started.
    pub(crate) fn fill(&self, recipients: Option<Arc<dyn SandboxRecipients>>) {
        let _ = self.0.recipients.set(recipients);
    }

    /// The context of tenant `tenant` if it is a sandbox. A tenant missing from the registry (multi-tenant
    /// mode) is refused with `tenant_not_found`: the call never reaches the real partner.
    //
    // Khách không có trong sổ: TỪ CHỐI, không coi là khách thật. Trước đây lỗi `tenant_not_found` được hiểu
    // "không phải sandbox" nên job còn sót của một sandbox đã xoá hẳn khỏi sổ gọi đối tác THẬT (thanh toán, SMS,
    // eKYC…). Không chọn "coi như sandbox": nhánh giả cần ngữ cảnh khách để ghi hộp thư giả, mà khách đã không
    // còn; trả kết quả giả (vd thanh toán thành công) cho một khách không tồn tại cũng sai. Lỗi để job thử lại
    // rồi bỏ cuộc — không ai nhận kết quả, không đối tác nào bị gọi.
    async fn sandbox(&self, tenant: TenantId) -> Result<Option<TenantContext>, Error> {
        if self.0.registry.mode() == TenancyMode::Single {
            return Ok(None);
        }
        match self.0.registry.tenant(tenant).await {
            Ok(context) => Ok(context.is_sandbox().then_some(context)),
            Err(error) => {
                if error.code() == "tenant_not_found" {
                    tracing::warn!(tenant = %tenant, "partner call refused: the tenant is not in the registry");
                }
                Err(error)
            }
        }
    }

    async fn mail_allowed(&self, sandbox: &TenantContext, to: &str) -> Result<bool, Error> {
        let Some(Some(recipients)) = self.0.recipients.get() else { return Ok(false) };
        let Some(email) = address_of(to) else { return Ok(false) };
        recipients.allowed(sandbox, &email).await
    }

    /// Wraps `api` if `T` is a partner contract; returns `api` unchanged for every other trait.
    //
    // `T` chỉ biết lúc biên dịch là "một kiểu nào đó": so `TypeId` (qua `dyn Any`) với từng hợp
    // đồng để lấy ra `Arc<dyn Hợp đồng>`, bọc, rồi ép ngược về `Arc<T>` — cả hai lần ép đều có
    // kiểm tra, sai kiểu thì trả `None` chứ không hỏng bộ nhớ.
    pub(crate) fn wrap<T>(&self, api: Arc<T>) -> Arc<T>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        macro_rules! guard {
            ($contract:path, $wrapper:ident) => {
                if let Some(inner) = (&api as &dyn Any).downcast_ref::<Arc<dyn $contract>>() {
                    let wrapped: Arc<dyn $contract> =
                        Arc::new($wrapper { inner: inner.clone(), guard: self.clone() });
                    let boxed: Box<dyn Any> = Box::new(wrapped);
                    if let Ok(back) = boxed.downcast::<Arc<T>>() {
                        return *back;
                    }
                }
            };
        }
        guard!(SmsSender, GuardedSms);
        guard!(WebPushSender, GuardedWebPush);
        guard!(MobilePushSender, GuardedMobilePush);
        guard!(Mailer, GuardedMailer);
        api
    }
}

/// The email in `Ada <ada@example.com>` or `ada@example.com`, lowercase; `None` unless it is a plain valid address
/// (`crate::values::email::is_valid`) with nothing after the closing `>`.
// Chặt: địa chỉ lạ (vd `"<owner@shop.example>"@evil.com` — local part trong nháy) thì bộ gửi thư có thể hiểu thành MỘT
// ĐỊA CHỈ KHÁC địa chỉ lớp này tách ra; không tách được chắc chắn thì coi là không được phép (giữ thư lại).
fn address_of(to: &str) -> Option<String> {
    let raw = match (to.rfind('<'), to.rfind('>')) {
        (Some(start), Some(end)) if start < end => {
            if !to[end + 1..].trim().is_empty() {
                return None;
            }
            &to[start + 1..end]
        }
        (None, None) => to,
        _ => return None,
    };
    crate::values::email::accepts(raw).then(|| crate::values::email::normalize(raw))
}

/// Records a simulated partner call in the fake mailbox.
async fn simulated(
    sandbox: &TenantContext,
    channel: HeldChannel,
    provider: &str,
    recipient: Option<&str>,
    subject: &str,
    body: serde_json::Value,
) -> Result<(), Error> {
    let mut message =
        HeldMessage::new(channel, provider, HeldReason::Simulated).subject(subject).body(body);
    if let Some(recipient) = recipient {
        message = message.recipient(recipient);
    }
    hold_back(sandbox, message).await
}

// ---- Tin nhắn --------------------------------------------------------------------------------

struct GuardedSms {
    inner: Arc<dyn SmsSender>,
    guard: PartnerGuard,
}

#[async_trait::async_trait]
impl SmsSender for GuardedSms {
    fn provider(&self) -> &'static str {
        self.inner.provider()
    }

    async fn send(&self, message: SmsMessage) -> Result<SmsReceipt, Error> {
        let Some(sandbox) = self.guard.sandbox(message.tenant).await? else {
            return self.inner.send(message).await;
        };
        let body = json!({"text": message.text, "reference": message.reference});
        let to = message.to.as_str().to_owned();
        simulated(&sandbox, HeldChannel::Sms, self.inner.provider(), Some(&to), "sms", body)
            .await?;
        Ok(SmsReceipt::new(format!("{SANDBOX_PREFIX}SMS-{}", message.reference)))
    }
}

fn push_body(content: &PushContent) -> serde_json::Value {
    json!({"body": content.body, "link": content.link, "reference": content.reference})
}

struct GuardedWebPush {
    inner: Arc<dyn WebPushSender>,
    guard: PartnerGuard,
}

#[async_trait::async_trait]
impl WebPushSender for GuardedWebPush {
    fn provider(&self) -> &'static str {
        self.inner.provider()
    }

    fn public_key(&self) -> String {
        self.inner.public_key()
    }

    async fn send(
        &self,
        tenant: TenantId,
        subscription: &WebPushSubscription,
        content: &PushContent,
    ) -> Result<PushDelivery, Error> {
        let Some(sandbox) = self.guard.sandbox(tenant).await? else {
            return self.inner.send(tenant, subscription, content).await;
        };
        // Endpoint của trình duyệt là định danh thiết bị: không ghi.
        simulated(
            &sandbox,
            HeldChannel::Push,
            self.inner.provider(),
            Some("web"),
            &content.title,
            push_body(content),
        )
        .await?;
        let provider_reference = format!("{SANDBOX_PREFIX}PUSH-{}", content.reference);
        Ok(PushDelivery::Sent { provider_reference })
    }
}

struct GuardedMobilePush {
    inner: Arc<dyn MobilePushSender>,
    guard: PartnerGuard,
}

#[async_trait::async_trait]
impl MobilePushSender for GuardedMobilePush {
    fn provider(&self) -> &'static str {
        self.inner.provider()
    }

    async fn send(
        &self,
        tenant: TenantId,
        device: &DeviceToken,
        content: &PushContent,
    ) -> Result<PushDelivery, Error> {
        let Some(sandbox) = self.guard.sandbox(tenant).await? else {
            return self.inner.send(tenant, device, content).await;
        };
        simulated(
            &sandbox,
            HeldChannel::Push,
            self.inner.provider(),
            Some(&device.platform),
            &content.title,
            push_body(content),
        )
        .await?;
        let provider_reference = format!("{SANDBOX_PREFIX}PUSH-{}", content.reference);
        Ok(PushDelivery::Sent { provider_reference })
    }
}

// ---- Mail ------------------------------------------------------------------------------------

struct GuardedMailer {
    inner: Arc<dyn Mailer>,
    guard: PartnerGuard,
}

#[async_trait::async_trait]
impl Mailer for GuardedMailer {
    async fn send(&self, tenant: &TenantContext, mail: Mail) -> Result<(), Error> {
        // Như các đối tác khác, tra sổ khách: ngữ cảnh dựng tay cho khách không có trong sổ bị từ chối
        // (`tenant_not_found`), không gửi thật.
        let sandbox = tenant.is_sandbox() || self.guard.sandbox(tenant.id()).await?.is_some();
        if !sandbox {
            return self.inner.send(tenant, mail).await;
        }
        if self.all_allowed(tenant, &mail).await? {
            return self.inner.send(tenant, mail).await;
        }
        // Người nhận riêng tư (`Mail::private_recipient`): người đọc hộp thư giả (`kernel.sandboxes.read`) không được biết
        // thư gửi tới ai — kể cả việc có thư: một thư bị giữ ngay sau một yêu cầu qua API công khai là lộ người nhận.
        // Bỏ hẳn, không gửi, không giữ; log không mang người nhận.
        if mail.private_recipient {
            // Như khách thật (`validation_failed`): thư riêng tư không có bản sao. Kiểm trước khi bỏ, để sandbox không
            // nhận thứ khách thật từ chối. Chỉ kiểm phần này: các lỗi khác của thư (địa chỉ, header, giới hạn) do module
            // gửi kiểm, sandbox không có bộ kiểm đó — thư sai mà bị bỏ ở đây thì không báo (ghi ở hợp đồng `Mail`).
            let copies: Vec<crate::error::FieldError> = [("cc", &mail.cc), ("bcc", &mail.bcc)]
                .into_iter()
                .filter(|(_, list)| !list.is_empty())
                .map(|(field, _)| {
                    crate::error::FieldError::new(
                        field,
                        "private_recipient",
                        "must be empty: the mail's recipient is private",
                    )
                })
                .collect();
            if !copies.is_empty() {
                return Err(Error::validation(copies));
            }
            tracing::info!(tenant_id = %tenant.id(), "sandbox mail with a private recipient dropped");
            return Ok(());
        }
        hold_back(tenant, held_mail(mail)).await
    }

    async fn send_in(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        mail: Mail,
    ) -> Result<(), Error> {
        // Transaction của khách A mà nêu khách B: thư của B nằm ở database hay hàng đợi của A. Lỗi lập trình của module,
        // chặn ở đây cho mọi bản cài `Mailer`.
        if transaction.tenant() != tenant.id() {
            return Err(Error::internal(
                "`Mailer::send_in` was given a transaction of another tenant than the mail's",
            ));
        }
        // Từ chối ở mọi khách như nhau, trước khi hỏi gì: nội dung thư riêng tư không được nằm chờ trong hàng đợi job.
        if mail.private_recipient {
            return Err(Error::internal(
                "a mail with a private recipient cannot wait in a transaction: send it with `Mailer::send`",
            ));
        }
        // Khác `send`: không tra sổ khách khi ngữ cảnh nói "không phải sandbox" — bên gọi đang giữ transaction ghi, mà
        // hỏi database điều khiển lúc đó là giữ hai kết nối. Transaction chỉ mở được trên khách có thật (ngữ cảnh do sổ
        // khách trao, loại khách không đổi), và job gửi thư chỉ chạy khi khách còn trong sổ. Sandbox thì vẫn phải đọc khách
        // gốc (ai vào được sandbox) trong lúc giữ transaction: đọc qua kết nối đọc, không chờ bên ghi; ít thư nên chấp nhận.
        if !tenant.is_sandbox() || self.all_allowed(tenant, &mail).await? {
            return self.inner.send_in(transaction, tenant, mail).await;
        }
        hold_back_in(transaction, tenant, held_mail(mail)).await
    }

    // Sandbox theo cùng hạn mức với khách thật: module chia đợt thư như nhau ở cả hai.
    async fn rate(&self, tenant: &TenantContext) -> Result<MailRate, Error> {
        self.inner.rate(tenant).await
    }
}

impl GuardedMailer {
    // Thư chỉ ra ngoài khi MỌI người nhận (to, cc, bcc) đều được phép: một người nhận lạ là giữ cả thư — gửi riêng phần
    // được phép thì người nhận thật thấy thư thiếu người, còn bỏ lặng lẽ người lạ thì người thử không biết.
    async fn all_allowed(&self, sandbox: &TenantContext, mail: &Mail) -> Result<bool, Error> {
        for recipient in mail.recipients() {
            if !self.guard.mail_allowed(sandbox, recipient).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

// Hộp thư giả ghi `to` và `cc` (người nhận đều thấy) nhưng chỉ ĐẾM `bcc`: địa chỉ bcc không lộ cho ai đọc hộp thư giả,
// như nó không lộ trong thư thật.
fn held_mail(mail: Mail) -> HeldMessage {
    HeldMessage::new(HeldChannel::Mail, "mail", HeldReason::RecipientNotAllowed)
        .recipient(mail.to)
        .subject(mail.subject)
        .body(json!({
            "text": mail.text,
            "html": mail.html.is_some(),
            "cc": mail.cc,
            "bcc_count": mail.bcc.len(),
            "attachments": mail.attachments,
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lay_dia_chi_mail_tu_ten_hien_thi() {
        assert_eq!(address_of("Ada <Ada@Example.com>").as_deref(), Some("ada@example.com"));
        assert_eq!(address_of(" bob@example.com ").as_deref(), Some("bob@example.com"));
        assert_eq!(address_of("not an address"), None);
        // Local part trong nháy: bộ gửi thư hiểu là một địa chỉ ở evil.com — không bao giờ coi là owner@shop.example.
        assert_eq!(address_of("\"<owner@shop.example>\"@evil.com"), None);
        assert_eq!(address_of("Owner <owner@shop.example> x@evil.com"), None);
    }
}
