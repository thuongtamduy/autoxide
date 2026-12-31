//! Email gửi tay có cc / bcc / đính kèm (`POST /messages/email`, tool `send_notification_email`): kiểm đầu vào (gom
//! MỌI lỗi vào một lần báo), chống trùng, kiểm file và giới hạn của module `mail`, chụp nội dung, event audit, gửi bản
//! đã chụp. Luật về bcc, đính kèm và nội dung: [`crate::mail_extras`].
//!
//! Vì sao chụp nội dung thay vì chặn `retry_message` của agent: thư dựng từ mẫu lúc gửi thì mọi lần gửi sau lúc duyệt
//! (job tự thử lại khi lỗi tạm thời, `retry_message` của bất kỳ ai có `notifications.send`) đều lấy mẫu MỚI — chặn
//! riêng `retry_message` của agent không đóng được đường job tự thử lại. Chụp một lần lúc nhận yêu cầu thì thư luôn
//! đúng nội dung đã được duyệt, dù ai hay cái gì gửi lại.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::mail::Mail;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde_json::Value;
use uuid::Uuid;

use crate::api::{Channel, Notification, NotificationKind, Outcome, Reason, Recipient, SkipReason};
use crate::entity::Message;
use crate::events::EmailRequested;
use crate::http_admin::RecipientRequest;
use crate::mail_extras::{EmailContent, MailExtras, MailExtrasRequest};
use crate::permissions::SEND;
use crate::service::{NotificationsService, notification_problems};

/// `error_code` của tin email gửi tay mang link không còn hợp lệ (lưu từ bản cũ): nội dung đã chụp không bóc link ra được
/// nên không gửi; lỗi vĩnh viễn.
const LINK_INVALID: &str = "notifications.link_invalid";
/// `error_code` của tin email gửi tay mà cột `mail_extras` không đọc được (sửa tay): lỗi vĩnh viễn, không thử lại.
const EXTRAS_UNREADABLE: &str = "notifications.mail_extras_unreadable";

/// `true` khi tin email gửi tay `row` có bản sao (cc / bcc) đã lưu; cột không đọc được thì coi như có (an toàn).
pub(crate) fn has_copies(row: &Message) -> bool {
    match MailExtras::load(row.mail_extras.as_deref()) {
        Ok(extras) => !extras.cc.is_empty() || !extras.bcc.is_empty(),
        Err(_) => true,
    }
}

/// Yêu cầu như người gọi gửi (REST / MCP), chưa kiểm.
pub(crate) struct EmailRequest {
    pub kind: String,
    pub recipient: RecipientRequest,
    pub extras: MailExtrasRequest,
    pub params: Value,
    pub link: Option<String>,
    pub locale: Option<String>,
    pub dedupe_key: String,
}

/// Email gửi tay đã kiểm: phần thêm và người gọi (ghi vào event).
pub(crate) struct ManualEmail {
    pub extras: MailExtras,
    pub actor: Actor,
}

impl ManualEmail {
    /// Event `notifications.email_requested` của tin `message_id`, cùng transaction với dòng tin.
    pub(crate) async fn record(
        &self,
        outbox: &Outbox,
        transaction: &TenantTx,
        tenant: &TenantContext,
        kind: &NotificationKind,
        message_id: Uuid,
        skipped: Option<SkipReason>,
    ) -> Result<(), Error> {
        let event = EmailRequested {
            message_id,
            kind: kind.key().to_owned(),
            to: 1,
            cc: self.extras.cc.len(),
            bcc: self.extras.bcc.len(),
            attachments: self.extras.attachments.clone(),
            skipped: skipped.map(|reason| reason.as_str().to_owned()),
        };
        outbox
            .record(
                transaction,
                tenant,
                self.actor,
                Some(format!("notifications.message:{message_id}")),
                &event,
            )
            .await
    }
}

/// Lỗi "không có file / không được xem" chung cho mọi đường kiểm file.
fn file_problem(field: String) -> FieldError {
    FieldError::new(field, "not_found", "there is no such file, or you may not view it")
}

impl NotificationsService {
    /// Gửi tay chỉ qua email, kèm cc / bcc / đính kèm. Thứ tự: permission (trước mọi tra cứu) → mọi lỗi đầu vào kể cả
    /// người nhận không có → khoá chống trùng đã dùng thì trả kết quả cũ (file đã xoá không làm lỗi lần gọi lại) →
    /// lỗi file và giới hạn của `mail`. Các lỗi gom thành MỘT `validation_failed`.
    pub(crate) async fn send_email_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        request: EmailRequest,
    ) -> Result<Outcome, Error> {
        principal.require(&SEND)?;
        let raw = request.recipient.email.is_some()
            || request.recipient.phone.is_some()
            || !request.extras.cc.is_empty()
            || !request.extras.bcc.is_empty();
        crate::messages::require_external(principal, raw)?;
        let mut problems = Vec::new();
        let kind = self.kinds.get(&request.kind);
        match &kind {
            None => problems.push(FieldError::new(
                "kind",
                "unknown",
                "is not a declared notification kind; see `GET /api/v1/notifications/kinds`",
            )),
            Some(kind) if kind.is_server_only() => {
                problems.push(crate::registry::server_only_field());
            }
            Some(kind) if !kind.channels.contains(&Channel::Email) => {
                problems.push(FieldError::new("kind", "no_email", "has no `email` channel"));
            }
            Some(_) => {}
        }
        let recipient = match request.recipient.parse() {
            Ok(recipient @ (Recipient::User(_) | Recipient::Email(_))) => Some(recipient),
            Ok(_) | Err(_) => {
                problems.push(FieldError::new(
                    "recipient",
                    "invalid",
                    "give exactly one of `user_id` or `email`",
                ));
                None
            }
        };
        let notification = Notification {
            kind: request.kind,
            // Chỉ dùng khi không có lỗi (khi đó `recipient` có).
            recipient: recipient.clone().unwrap_or(Recipient::TenantAdmins),
            params: request.params,
            link: request.link,
            locale: request.locale,
            dedupe_key: request.dedupe_key,
            reason: Some(Reason::Manual),
        };
        problems.extend(notification_problems(&self.links, &notification));
        // Danh sách file như người gọi gửi (`extras` bỏ file trùng): lỗi trỏ theo số ô của danh sách này.
        let named = request.extras.attachments.clone();
        let extras = MailExtras::from_request(request.extras, principal, &mut problems);
        // Loại tin cần đồng ý: chỉ kiểm được đồng ý của người nhận chính (tài khoản), không của địa chỉ bản sao.
        if let Some(kind) = &kind
            && kind.consent.is_some()
        {
            for (field, copies) in [("cc", &extras.cc), ("bcc", &extras.bcc)] {
                if !copies.is_empty() {
                    problems.push(FieldError::new(
                        field,
                        "consent_required",
                        "must be empty: this kind needs the recipient's consent, and a copy address has no account whose consent can be checked",
                    ));
                }
            }
        }
        // Người nhận: email sai dạng hay người dùng không có trong khách cũng là lỗi đầu vào.
        let mut to = None;
        let mut recipient_key = None;
        if let Some(recipient) = &recipient {
            match self.resolve(tenant, recipient).await {
                Ok(found) => {
                    recipient_key = Some(found.recipient_key.clone());
                    to = found.email;
                }
                Err(error) if error.kind() == ErrorKind::Validation => {
                    if error.fields().is_empty() {
                        problems.push(FieldError::new(
                            "recipient.user_id",
                            "not_found",
                            "there is no user with this id in the tenant",
                        ));
                    } else {
                        problems.extend(error.fields().iter().cloned());
                    }
                }
                Err(error) => return Err(error),
            }
        }
        // Chỉ tin trước đó tới CHÍNH người nhận này (cùng loại, cùng khoá) được trả lại: không dò được người khác.
        if problems.is_empty()
            && let Some(recipient_key) = &recipient_key
            && let Some(outcome) = self
                .existing_outcome(
                    tenant,
                    &notification.kind,
                    recipient_key,
                    &notification.dedupe_key,
                )
                .await?
        {
            return Ok(outcome);
        }
        problems
            .extend(extras.file_problems(&named, self.files.as_deref(), tenant, principal).await?);
        // Giới hạn và quyền đọc file theo luật của module `mail` (khi có), chỉ khi mọi thứ khác đã đúng.
        if problems.is_empty()
            && let (Some(check), Some(to)) = (&self.mail_check, &to)
        {
            let mut mail = extras.clone().apply(Mail::new(to.clone(), "", ""));
            mail.attachments = named;
            match check.check(tenant, &mail).await {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::Validation => {
                    // Trường `to` của `Mail` là người nhận của yêu cầu này.
                    problems.extend(error.fields().iter().cloned().map(|mut problem| {
                        if problem.field == "to" {
                            problem.field = "recipient".to_owned();
                        }
                        problem
                    }));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    problems.push(file_problem("attachments".to_owned()));
                }
                Err(error) => return Err(error),
            }
        }
        let (Some(kind), true) = (kind, problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let manual = ManualEmail { extras, actor: Actor::from(principal) };
        self.notify_email(tenant, &kind, notification, &manual).await
    }

    /// Nội dung email của tin gửi tay, dựng một lần lúc nhận yêu cầu: (nội dung, đã phải dùng mẫu mặc định).
    pub(crate) async fn manual_content(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        locale: &str,
        params: &str,
        link: Option<&str>,
    ) -> Result<(EmailContent, bool), Error> {
        // Dòng tạm chỉ để dựng mẫu (bộ dựng đọc loại, kênh, ngôn ngữ, tham số, link); không ghi xuống database.
        let probe = Message {
            id: Uuid::nil(),
            tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
            kind: kind.key().to_owned(),
            category: kind.category.as_str().to_owned(),
            reason: Reason::Manual.as_str().to_owned(),
            channel: Channel::Email.as_str().to_owned(),
            user_id: None,
            address: None,
            locale: locale.to_owned(),
            params: params.to_owned(),
            link: link.map(str::to_owned),
            status: "queued".to_owned(),
            skip_reason: String::new(),
            attempts: 0,
            provider_reference: None,
            error_code: None,
            dedupe_key: String::new(),
            recipient_key: String::new(),
            created_at: Timestamp::now(),
            sent_at: None,
            deliver_after: None,
            mail_extras: None,
        };
        let rendered = self.render(tenant, kind, &probe).await?;
        let content = self.email_content(tenant, &rendered, link, locale).await?;
        Ok((content, rendered.fallback))
    }

    /// Gửi tin email gửi tay `row`: đúng nội dung đã chụp, kèm bản sao, file và người gọi. Cột hỏng hay thiếu nội
    /// dung → tin `failed` (lỗi vĩnh viễn, không thử lại tới hết lượt).
    pub(crate) async fn send_manual_email(
        &self,
        tenant: &TenantContext,
        row: &Message,
    ) -> Result<crate::delivery::Sent, Error> {
        use crate::delivery::Sent;
        let Some(mailer) = &self.mailer else {
            return Ok(Sent::Skipped(SkipReason::ChannelDisabled));
        };
        let Some(address) = &row.address else {
            return Ok(Sent::Skipped(SkipReason::NoAddress));
        };
        // Nội dung đã chụp từ bản cũ có thể mang link không còn hợp lệ; không bóc được khỏi nội dung nên không gửi.
        if row.link.as_deref().is_some_and(|link| !self.links.valid(link)) {
            return Ok(Sent::Failed(LINK_INVALID.to_owned()));
        }
        let Ok(mut extras) = MailExtras::load(row.mail_extras.as_deref()) else {
            return Ok(Sent::Failed(EXTRAS_UNREADABLE.to_owned()));
        };
        let Some(content) = extras.content.take() else {
            return Ok(Sent::Failed(EXTRAS_UNREADABLE.to_owned()));
        };
        let mail = Mail::new(address.clone(), content.subject, content.text)
            .html(content.html)
            .dedupe_key(format!("notifications:{}", row.id));
        // Loại tin tắt được: link huỷ nhận một chạm cho người nhận `to` (bản cc / bcc không mang: module `mail` bỏ).
        let mail = match self.kinds.get(&row.kind) {
            Some(kind) => self.with_unsubscribe(tenant, &kind, row.user_id, mail).await?,
            None => mail,
        };
        // Module `mail` kiểm giới hạn của nó và đọc file bằng quyền người gọi gốc (lỗi kiểm tra là lỗi vĩnh viễn).
        mailer.send(tenant, crate::delivery::recipient_account(extras.apply(mail), row)).await?;
        Ok(Sent::Done(None))
    }
}
