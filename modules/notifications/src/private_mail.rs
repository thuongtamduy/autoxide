//! Tin `privacy` tới địa chỉ thô của người không tài khoản / người giám hộ ([`PRIVATE_ADDRESS_KINDS`]: kết quả yêu
//! cầu, link yêu cầu, xác nhận địa chỉ): KHÔNG ghi dòng `notifications_messages`, đưa thẳng sang hàng đợi của `mail`
//! dưới dạng người nhận riêng tư (`Mail::private_recipient`: `mail` giữ địa chỉ ngoài payload job, không hiện ở nhật
//! ký, xoá khi job xong).
//!
//! Vì: dòng nhật ký gửi mang địa chỉ thô, tham số (token, link còn hạn) và khoá chống trùng có ID của event — người giữ
//! `notifications.messages.read` lấy ID đó từ event (audit, webhook) rồi thấy dòng ⇒ biết "địa chỉ X có hồ sơ
//! privacy"; bản xuất khách (`kernel.data.export`) cũng chép nguyên dòng. Không có dòng thì không có gì để đọc.
//!
//! Chống gửi trùng khi event giao lại: một dấu "đã gửi" trong bảng throttle của module (`kernel` lưu khoá dạng HMAC theo
//! khoá của khách — đọc bảng không suy ra được ID event hay địa chỉ), giữ một ngày (lần xin link của `privacy` cũng
//! chỉ giữ một ngày: giao lại sau đó không gửi gì; kết quả yêu cầu / xác nhận địa chỉ giao lại sau một ngày có thể gửi
//! thêm một thư). Dấu chỉ đặt SAU khi thư đã vào hàng đợi: lỗi ở bất kỳ bước nào không để lại dấu, nên lần giao lại luôn gửi
//! được — không có trạng thái "đã giữ chỗ mà chưa gửi" làm mất thư. Đổi lại: hai lần giao đồng thời, hay đặt dấu lỗi,
//! có thể gửi hai thư (thư trùng vô hại hơn thư mất).
//!
//! Lỗi (kiểm dấu, dựng nội dung, đưa vào hàng đợi):
//! - link yêu cầu (`PRIVACY_REQUEST_LINK` / `_TOKEN` / `_NONE`, chung một nhãn trong log và khoá "đã gửi"): chỉ ghi log (không ghi địa chỉ), lần giao event không thất bại
//!   hay thử lại — để kết quả giao (lỗi, số lần thử) không khác nhau theo địa chỉ có khớp chủ thể hay không; thư mất thì người xin bấm xin lại;
//! - kết quả yêu cầu, xác nhận địa chỉ liên hệ: trả lỗi, event được giao lại (thông báo pháp luật bắt buộc không được
//!   mất lặng lẽ; người xử lý yêu cầu vốn biết yêu cầu có địa chỉ liên hệ, không có gì để giấu).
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

/// Tin `kind` tới `recipient` đi đường riêng tư: loại tin riêng tư, gửi tới địa chỉ thô (email hay số điện thoại — không
/// phải tài khoản). Số điện thoại: loại riêng tư chỉ có kênh email nên không gửi gì, và cũng không để lại dòng.
pub(crate) fn is_private(kind: &NotificationKind, recipient: &Recipient) -> bool {
    matches!(recipient, Recipient::Email(_) | Recipient::Phone(_))
        && crate::registry::is_private_address_kind(kind.key())
}

/// Khoá chống trùng trong bảng throttle (kernel băm bằng HMAC theo khoá khách trước khi lưu).
fn sent_key(kind: &NotificationKind, dedupe_key: &str) -> String {
    format!("private-sent:{}:{dedupe_key}", label(kind))
}

/// Tên loại tin trong khoá "đã gửi" và log: ba loại thư của một lần xin link (link, token, "không có hồ sơ") chung một
/// nhãn — một lần xin chỉ một thư dù lần giao sau ra loại khác, và log không nói địa chỉ có khớp hồ sơ không.
fn label(kind: &NotificationKind) -> &'static str {
    if swallows_errors(kind) { "notifications.privacy_request_link" } else { kind.key() }
}

/// Lỗi của loại này chỉ ghi log (xem đầu file): link yêu cầu, nơi event không được khác nhau theo nhánh khớp địa chỉ.
fn swallows_errors(kind: &NotificationKind) -> bool {
    [
        crate::registry::PRIVACY_REQUEST_LINK,
        crate::registry::PRIVACY_REQUEST_TOKEN,
        crate::registry::PRIVACY_REQUEST_NONE,
    ]
    .iter()
    .any(|link| link.key() == kind.key())
}

/// Ghi log lỗi (không địa chỉ); trả `Ok` với loại nuốt lỗi, còn lại trả lỗi để event được giao lại.
fn failed(kind: &NotificationKind, error: Error) -> Result<Outcome, Error> {
    tracing::warn!(
        kind = label(kind),
        code = error.code(),
        "private notification not queued for mail"
    );
    if swallows_errors(kind) { Ok(Outcome::default()) } else { Err(error) }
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
        let Some(address) = who.email else {
            return Ok(Outcome::default());
        };
        let Some(mailer) = self.mailer.as_ref() else {
            // Máy chủ không có bên gửi mail: thông báo không đi được (đường thường để lại dòng `channel_disabled`; ở đây
            // không có dòng nên ghi log, không ghi địa chỉ).
            tracing::warn!(
                kind = label(kind),
                "private notification not sent: no mail sender installed"
            );
            return Ok(Outcome::default());
        };
        if !kind.channels.contains(&Channel::Email) {
            return Ok(Outcome::default());
        }
        let key = sent_key(kind, &notification.dedupe_key);
        match self.private_sent.check(tenant, &key).await {
            Ok(outcome) if outcome.is_allowed() => {}
            // Đã đưa vào hàng đợi ở lần giao trước.
            Ok(_) => return Ok(Outcome::default()),
            Err(error) => return failed(kind, error),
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
            return failed(kind, error);
        }
        // Đặt dấu "đã gửi": trần 0 nên một lượt là khoá đủ một ngày (`check` ở trên thấy khoá). Lỗi chỉ ghi log: thư đã
        // vào hàng đợi, lần giao lại có thể gửi thêm một thư.
        if let Err(error) = self.private_sent.record(tenant, &key).await {
            tracing::warn!(
                kind = label(kind),
                code = error.code(),
                "private notification not marked as sent"
            );
        }
        Ok(Outcome::default())
    }
}
