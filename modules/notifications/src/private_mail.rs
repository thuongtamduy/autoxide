//! Tin `privacy` tới địa chỉ thô của người không tài khoản / người giám hộ ([`PRIVATE_ADDRESS_KINDS`]: kết quả yêu
//! cầu, link yêu cầu, xác nhận địa chỉ): KHÔNG ghi dòng `notifications_messages`, đưa thẳng sang hàng đợi của `mail`
//! dưới dạng người nhận riêng tư (`Mail::private_recipient`: `mail` giữ địa chỉ ngoài payload job, không hiện ở nhật
//! ký, xoá khi job xong).
//!
//! Vì: dòng nhật ký gửi mang địa chỉ thô, tham số (token, link còn hạn) và khoá chống trùng có ID của event — người giữ
//! `notifications.messages.read` lấy ID đó từ event (audit, webhook) rồi thấy dòng ⇒ biết "địa chỉ X có hồ sơ
//! privacy"; bản xuất khách (`kernel.data.export`) cũng chép nguyên dòng. Không có dòng thì không có gì để đọc.
//!
//! Chống gửi trùng khi event giao lại: một khoá trong bảng throttle của module (`kernel` lưu khoá dạng HMAC theo khoá
//! của khách — đọc bảng không suy ra được ID event hay địa chỉ), giữ một ngày (link yêu cầu cũng hết hạn sau một ngày).
//!
//! Quan sát được như nhau dù địa chỉ có khớp hồ sơ hay không: lỗi đưa thư vào hàng đợi chỉ ghi log (không ghi địa
//! chỉ), trả khoá, không làm event thất bại hay thử lại — thử lại gửi là việc của job `mail` (job riêng tư cũng ẩn).
//! Đổi lại: hàng đợi `mail` hỏng đúng lúc đó thì thư đó mất; người xin bấm xin lại.
//!
//! [`PRIVATE_ADDRESS_KINDS`]: crate::registry::PRIVATE_ADDRESS_KINDS

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::mail::Mail;
use uuid::Uuid;

use crate::api::{Channel, Notification, NotificationKind, Outcome, Recipient};
use crate::entity::Message;
use crate::service::NotificationsService;

/// Tin `kind` tới `recipient` đi đường riêng tư: loại tin riêng tư, gửi tới địa chỉ thô (không phải tài khoản).
pub(crate) fn is_private(kind: &NotificationKind, recipient: &Recipient) -> bool {
    matches!(recipient, Recipient::Email(_)) && crate::registry::is_private_address_kind(kind.key())
}

/// Khoá chống trùng trong bảng throttle (kernel băm bằng HMAC theo khoá khách trước khi lưu).
fn sent_key(kind: &NotificationKind, dedupe_key: &str) -> String {
    format!("private-sent:{}:{dedupe_key}", kind.key())
}

impl NotificationsService {
    /// Gửi tin riêng tư (xem đầu file). Kết quả luôn rỗng: không có dòng tin, không ID để trả.
    pub(crate) async fn notify_private(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        notification: Notification,
    ) -> Result<Outcome, Error> {
        // Địa chỉ sai dạng: lỗi kiểm như đường thường (bên gọi bỏ qua, không thử lại).
        let who = self.resolve(tenant, &notification.recipient).await?;
        let (Some(address), Some(mailer)) = (who.email, self.mailer.as_ref()) else {
            return Ok(Outcome::default());
        };
        if !kind.channels.contains(&Channel::Email) {
            return Ok(Outcome::default());
        }
        let key = sent_key(kind, &notification.dedupe_key);
        match self.private_sent.take(tenant, &key, 1).await {
            Ok(taken) if taken.granted > 0 => {}
            // Đã đưa vào hàng đợi ở lần giao trước.
            Ok(_) => return Ok(Outcome::default()),
            // Không lấy được khoá: như lỗi hàng đợi bên dưới — chỉ log, để event không lộ nhánh "địa chỉ khớp".
            Err(error) => {
                tracing::warn!(
                    kind = kind.key(),
                    code = error.code(),
                    "private notification not queued for mail"
                );
                return Ok(Outcome::default());
            }
        }
        let locale = notification
            .locale
            .as_deref()
            .and_then(Language::from_tag)
            .unwrap_or(Language::En)
            .tag();
        // Dòng chỉ ở trong bộ nhớ: bộ dựng nội dung đọc tin theo dạng dòng.
        let row = Message {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            kind: kind.key().to_owned(),
            category: kind.category.as_str().to_owned(),
            reason: notification
                .reason
                .map(|reason| reason.as_str().to_owned())
                .unwrap_or_default(),
            channel: Channel::Email.as_str().to_owned(),
            user_id: None,
            address: Some(address.clone()),
            locale: locale.to_owned(),
            params: notification.params.to_string(),
            link: notification.link.clone(),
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
        let queued = async {
            let rendered = self.render(tenant, kind, &row).await?;
            let content =
                self.email_content(tenant, &rendered, row.link.as_deref(), &row.locale).await?;
            // `mail` chống trùng theo `dedupe_key` (và lấy phần đầu làm nhãn nguồn): khoá ngẫu nhiên — không mang ID
            // event hay địa chỉ; chống trùng đã làm ở trên.
            let mail = Mail::new(address, content.subject, content.text)
                .html(content.html)
                .dedupe_key(format!("notifications:{}", Uuid::now_v7()))
                .private_recipient();
            mailer.send(tenant, mail).await
        }
        .await;
        if let Err(error) = queued {
            tracing::warn!(
                kind = kind.key(),
                code = error.code(),
                "private notification not queued for mail"
            );
            if let Err(error) = self.private_sent.clear(tenant, &key).await {
                tracing::warn!(
                    kind = kind.key(),
                    code = error.code(),
                    "private notification key not released"
                );
            }
        }
        Ok(Outcome::default())
    }
}
