//! Người nhận chuẩn hoá: số điện thoại E.164, khoá người nhận (`recipient_key`, chỉ bản băm có khoá của địa chỉ thô) và khoá
//! đếm giới hạn mỗi giờ.

use autoxide_kernel::error::Error;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::provider::{hex, hmac_sha256};
use uuid::Uuid;

use crate::api::Recipient;

/// Số điện thoại `raw` ở dạng E.164. `country`: mã nước gọi cho số viết dạng trong nước
/// (`AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE`); `None`: chỉ nhận số quốc tế (`+…`, `00…`) — core không đoán nước.
pub(crate) fn parse_phone(raw: &str, country: Option<&str>) -> Option<PhoneNumber> {
    match country {
        Some(country) => PhoneNumber::parse(raw, country),
        None => {
            let trimmed = raw.trim();
            // `PhoneNumber::parse` cần một mã nước cho số không `+`; không có thì chỉ đưa số quốc tế vào.
            (trimmed.starts_with('+') || trimmed.starts_with("00"))
                .then(|| PhoneNumber::parse(trimmed, "0"))
                .flatten()
        }
    }
}

/// Khoá người nhận của người dùng `user` (cột `recipient_key`, khoá giới hạn mỗi giờ).
pub(crate) fn user_key(user: Uuid) -> String {
    format!("user:{user}")
}

/// Mục đích của khoá băm địa chỉ thô (khoá con theo khách của khoá gốc máy chủ, `SecretKey::derive_for`).
const ADDRESS_PURPOSE: &str = "notifications.recipient";

/// Khoá người nhận của địa chỉ thô đã chuẩn hoá: HMAC-SHA256 theo khoá của khách (192 bit đầu, hex), không giữ địa chỉ
/// đọc thẳng được. Không dùng SHA-256 trần: người đọc được cột (bản xuất của khách, nhật ký gửi) băm thử một địa chỉ đoán
/// trước là biết người đó đã nhận tin; có khoá thì không băm thử được, và khoá khác nhau giữa các khách nên cùng địa chỉ
/// ở hai khách không ghép được. Quá hạn lưu job dọn (`crate::purge`) thay bằng `purged:<id>`.
///
/// `secret` rỗng (không có khoá gốc của máy chủ — kernel luôn cấp, nên chỉ khi dựng sai) là lỗi: không có đường băm trần.
/// Đổi khoá gốc thì khoá này đổi: tin cũ hơn không còn khớp chống trùng (một lần giao lại event cũ có thể gửi thêm).
pub(crate) async fn address_key(
    secret: Option<&SecretKey>,
    tenant: &TenantContext,
    scheme: &str,
    normalized: &str,
) -> Result<String, Error> {
    let Some(secret) = secret else {
        return Err(Error::internal(
            "notifications: no server secret key to hash a raw recipient address",
        ));
    };
    let key = secret.derive_for(tenant.id(), ADDRESS_PURPOSE).await?;
    let mut mac = hex(&hmac_sha256(&key, normalized.as_bytes()));
    // Cột `recipient_key` dài 64 ký tự: tiền tố (6) + 48 hex.
    mac.truncate(48);
    Ok(format!("{scheme}:{mac}"))
}

/// `raw` (người gọi viết) chuẩn hoá để lưu và tra, khi luật email của kernel nhận cả dạng gốc lẫn dạng chữ thường
/// (`email::accepts`, cùng luật với auth); `None` khi sai dạng. Mọi chỗ nhận địa chỉ email của module dùng hàm này.
pub(crate) fn accepted_email(raw: &str) -> Option<String> {
    autoxide_kernel::unstable::email::accepts(raw)
        .then(|| autoxide_kernel::unstable::email::normalize(raw))
}

/// Khoá người nhận đã chuẩn hoá của một người nhận đơn (email viết thường, số E.164; địa chỉ chỉ giữ bản băm có khoá);
/// `None` khi địa chỉ sai dạng hay là nhóm người nhận (nhóm được mở thành từng người trước khi ghi).
pub(crate) async fn recipient_key(
    secret: Option<&SecretKey>,
    tenant: &TenantContext,
    recipient: &Recipient,
    country: Option<&str>,
) -> Result<Option<String>, Error> {
    match recipient {
        Recipient::User(id) => Ok(Some(user_key(*id))),
        Recipient::Email(raw) => match accepted_email(raw) {
            Some(email) => address_key(secret, tenant, "email", &email).await.map(Some),
            None => Ok(None),
        },
        Recipient::Phone(raw) => match parse_phone(raw, country) {
            Some(phone) => address_key(secret, tenant, "phone", phone.as_str()).await.map(Some),
            None => Ok(None),
        },
        Recipient::TenantAdmins | Recipient::Holders(_) | Recipient::HoldersAcross(_) => Ok(None),
    }
}

/// Khoá đếm giới hạn mỗi giờ của một tin. Tin của lần gửi cho nhiều người (khoá `~admins:…`, `~group:…`) đếm ở ngăn
/// riêng của cách chọn đó: nếu chung ngăn với tin gửi thẳng, người gọi gửi cho nhóm đủ số lần rồi gửi `user_id = X`
/// sẽ thấy `throttled` đúng khi X ở trong nhóm (dò được ai là quản trị viên / ai giữ quyền).
pub(crate) fn throttle_key(dedupe_key: &str, recipient_key: &str) -> String {
    match dedupe_key.strip_prefix('~').and_then(|rest| rest.split_once(':')) {
        Some((selection, _)) => format!("~{selection}|{recipient_key}"),
        None => recipient_key.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::accepted_email;

    // `КОТ` chỉ giống chữ Latin khi viết hoa: từ chối như auth, dù dạng chữ thường (`кот`) hợp lệ.
    #[test]
    fn email_kiem_ca_dang_goc() {
        assert_eq!(accepted_email(" Ada@Example.com ").as_deref(), Some("ada@example.com"));
        assert_eq!(accepted_email("\u{41A}\u{41E}\u{422}@example.com"), None);
        assert_eq!(accepted_email("\u{212A}ot@example.com"), None);
        assert_eq!(accepted_email("nope"), None);
    }
}
