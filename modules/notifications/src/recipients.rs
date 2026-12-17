//! Người nhận chuẩn hoá: số điện thoại E.164, khoá người nhận (`recipient_key`, chỉ bản băm của địa chỉ thô) và khoá
//! đếm giới hạn mỗi giờ.

use autoxide_kernel::unstable::phone::PhoneNumber;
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

/// Khoá người nhận của địa chỉ thô đã chuẩn hoá: chỉ giữ bản băm (SHA-256), không giữ địa chỉ đọc thẳng được; quá hạn
/// lưu job dọn (`crate::purge`) thay bản băm bằng `purged:<id>` (băm số điện thoại dò ngược được).
pub(crate) fn address_key(scheme: &str, normalized: &str) -> String {
    format!("{scheme}:{}", autoxide_kernel::secret::sha256(normalized))
}

/// Khoá người nhận đã chuẩn hoá của một người nhận đơn (email viết thường, số E.164; địa chỉ chỉ giữ bản băm); `None`
/// khi địa chỉ sai dạng hay là nhóm người nhận (nhóm được mở thành từng người trước khi ghi).
pub(crate) fn recipient_key(recipient: &Recipient, country: Option<&str>) -> Option<String> {
    match recipient {
        Recipient::User(id) => Some(user_key(*id)),
        Recipient::Email(raw) => {
            let email = raw.trim().to_lowercase();
            autoxide_kernel::unstable::email::is_valid(&email).then(|| address_key("email", &email))
        }
        Recipient::Phone(raw) => {
            parse_phone(raw, country).map(|phone| address_key("phone", phone.as_str()))
        }
        Recipient::TenantAdmins | Recipient::Holders(_) => None,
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
