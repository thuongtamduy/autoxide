//! Kết nối SMTP riêng của khách (cài đặt của khách, nhóm kết nối đối tác): URL, nước của nhà cung cấp, người gửi.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use autoxide_kernel::error::FieldError;
use autoxide_kernel::tenancy::TenantSetting;
use autoxide_kernel::unstable::tenancy::CONNECTION_GROUP;
use lettre::message::Mailbox;

/// Máy chủ SMTP riêng của khách (URL có mật khẩu: lưu mã hoá, không bao giờ trả ra).
pub(crate) const TENANT_SMTP_URL: TenantSetting = TenantSetting::new(
    "mail.connection.smtp.url",
    "SMTP server this tenant's mail goes through, like `smtps://user:password@smtp.example.com`; \
     with a password the connection must be encrypted (`smtps://` or `smtp://…?tls=required`). Set \
     `mail.connection.smtp.from` with it: without a sender, this tenant's mail fails (`mail.sender_missing`). Unset: \
     the server's own (`AUTOXIDE_MAIL_SMTP_URL`).",
)
.secret()
.group(CONNECTION_GROUP)
.checked(check_smtp_url);

/// Nước của máy chủ SMTP riêng của khách (sổ bên xử lý dữ liệu).
pub(crate) const TENANT_SMTP_COUNTRY: TenantSetting = TenantSetting::new(
    "mail.connection.smtp.country",
    "Country (ISO 3166-1 alpha-2, like `VN`) of the company that runs this tenant's own SMTP server \
     (`mail.connection.smtp.url`), or of its servers when they are in another country; shown in the register of \
     data processors and transfers abroad.",
)
.group(CONNECTION_GROUP)
.checked(check_country);

fn check_country(raw: &str) -> Result<(), FieldError> {
    autoxide_kernel::unstable::tenancy::parse_country(raw, "value").map(|_| ()).map_err(|_| {
        FieldError::new(
            "value",
            "invalid",
            "must be a two-letter ISO 3166-1 country code, like `VN`",
        )
    })
}

/// `AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS` cho bộ kiểm LÚC LƯU: bộ kiểm cấu hình của khách là con trỏ
/// hàm (không mang trạng thái) nên đọc cờ ở đây, đặt lúc module khởi động. Chỉ bật, không tắt lại
/// (một process chạy một module `mail`; test chạy song song không giẫm nhau). Lúc KẾT NỐI dùng cờ
/// của chính [`Sender`](crate::sender::Sender).
static ALLOW_PRIVATE_NETWORKS: AtomicBool = AtomicBool::new(false);

pub(crate) fn allow_private_networks(allow: bool) {
    ALLOW_PRIVATE_NETWORKS.fetch_or(allow, Ordering::Relaxed);
}

fn private_allowed() -> bool {
    ALLOW_PRIVATE_NETWORKS.load(Ordering::Relaxed)
}

/// Kiểm lúc khách lưu: `smtp://` / `smtps://`, host không bị biết trước là
/// nội bộ, có mật khẩu thì kết nối bắt buộc mã hoá. Tên miền được kiểm lại lúc kết nối ([`Transport::tenant_smtp`]).
fn check_smtp_url(raw: &str) -> Result<(), FieldError> {
    let url = autoxide_kernel::unstable::net::check_target_url(
        raw,
        &crate::transport::SCHEMES,
        private_allowed(),
    )?;
    // Mật khẩu SMTP của khách không bao giờ đi qua kết nối không mã hoá.
    if crate::transport::password_encrypted(&url) {
        Ok(())
    } else {
        Err(FieldError::new(
            "value",
            "insecure",
            "must use an encrypted connection when it has a password: `smtps://` or `smtp://…?tls=required`",
        ))
    }
}

/// Kết nối SMTP riêng của khách được dùng lại chừng này rồi phân giải lại (IP của máy chủ có thể đổi).
pub(crate) const TENANT_TRANSPORT_TTL: Duration = Duration::from_secs(600);

/// Người gửi riêng của khách. Cùng nhóm kết nối: địa chỉ gửi đi kèm tài khoản SMTP (tên miền của
/// nó phải được máy chủ SMTP cho gửi).
pub(crate) const TENANT_FROM: TenantSetting = TenantSetting::new(
    "mail.connection.smtp.from",
    "Sender of this tenant's mail through its own SMTP server (`mail.connection.smtp.url`), like \
     `Shop <no-reply@shop.example>`; its domain must be allowed to send through that server (SPF, DKIM, DMARC). \
     Required with `mail.connection.smtp.url`: the server's own sender is never used through a tenant's server. \
     Without the tenant's own SMTP server it is not used: mail goes out as the server's own (`AUTOXIDE_MAIL_FROM`).",
)
.group(CONNECTION_GROUP)
.checked(check_mailbox);

/// Kiểm lúc khách lưu: một hộp thư đọc được, địa chỉ theo luật email chung (`email::accepts`). Giá trị khác từng được
/// lưu rồi làm mọi thư của khách lỗi lúc gửi.
fn check_mailbox(raw: &str) -> Result<(), FieldError> {
    let accepted = raw
        .trim()
        .parse::<Mailbox>()
        .is_ok_and(|mailbox| autoxide_kernel::unstable::email::accepts(mailbox.email.as_ref()));
    accepted.then_some(()).ok_or_else(|| {
        FieldError::new(
            "value",
            "email",
            "must be a mailbox, like `Shop <no-reply@shop.example>` or `no-reply@shop.example`",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::check_mailbox;

    // Người gửi của khách theo cùng luật email với người nhận: `КОТ` chỉ giống chữ Latin khi viết hoa, bị từ chối.
    #[test]
    fn nguoi_gui_theo_luat_email_chung() {
        assert!(check_mailbox("Shop <no-reply@shop.example>").is_ok());
        assert!(check_mailbox(" no-reply@shop.example ").is_ok());
        assert!(check_mailbox("not a mailbox").is_err());
        assert!(check_mailbox("Shop <\u{41A}\u{41E}\u{422}@shop.example>").is_err());
    }
}
