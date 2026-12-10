//! Sổ loại thông báo: module khác khai qua `Notifier::declare` trong `Module::start` của chúng — SAU
//! khi `notifications` đã khởi động — nên sổ dùng chung (`Arc`) và khoá đọc / ghi bên trong.

use std::collections::BTreeMap;
use std::sync::RwLock;

use autoxide_kernel::error::Error;

use crate::api::{Category, Channel, NotificationKind, NotificationTemplate};

/// Loại thông báo của nền tảng gửi tới quản trị viên mọi khách (giao dịch: tắt được).
pub(crate) const PLATFORM_NOTICE: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new("notifications.platform_notice", "{title}", "{body}", "{title}"),
);

/// Job người dùng yêu cầu (bản xuất, thao tác hàng loạt…) đã xong hay hỏng.
pub(crate) const JOB_FINISHED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    NotificationTemplate::new(
        "notifications.job_finished",
        "{label}: {status}",
        "The background job you asked for ({label}) is {status}. Open the jobs list to see the result or download the file.",
        "{label}: {status}",
    ),
);

/// Thông báo bảo mật của nền tảng (không tắt được).
pub(crate) const PLATFORM_SECURITY_NOTICE: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.platform_security_notice",
        "{title}",
        "{body}",
        "{title}",
    ),
);

/// Tài khoản khẩn cấp (break-glass, module `auth`) vừa đăng nhập: báo mọi quản trị viên của khách (bảo mật, không tắt
/// được) để kiểm vì sao nó được dùng.
pub(crate) const EMERGENCY_SIGN_IN: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.emergency_sign_in",
        "An emergency account signed in",
        "The emergency (break-glass) account {account} signed in ({method}). Check why it was used; if nobody \
         expected it, lock the account and change its credentials.",
        "Emergency account signed in",
    ),
);

/// Mật khẩu của tài khoản vừa đổi (module `auth`): mail bảo mật tới chính chủ tài khoản, để người bị chiếm tài khoản
/// biết mà lấy lại. Không mang token hay mật khẩu; chỉ email vì người bị chiếm có thể không còn vào được ứng dụng.
pub(crate) const PASSWORD_CHANGED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.password_changed",
        "Your password was changed",
        "The password of your account {account} was changed on {changed_at} (UTC). If you did this, there is \
         nothing to do. If you did not, reset your password now with \"Forgot password\" on the sign-in page and \
         tell your administrator.",
        "Password changed",
    ),
);

// Nhắc hạn của module `privacy` (Luật 91/2025/QH15, NĐ 356/2025/NĐ-CP). Nhóm bảo mật: lời nhắc hạn luật định không
// tắt được, không bị giới hạn số tin mỗi giờ (job nhắc có thể ghi nhiều lời nhắc cùng lúc) và không bị giờ yên lặng
// giữ lại; mỗi hạn chỉ nhắc hai lần (trước hạn và khi quá hạn) nên không thành phiền.

/// Một yêu cầu của chủ thể dữ liệu sắp tới hạn luật định.
pub(crate) const PRIVACY_REQUEST_DUE_SOON: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_due_soon",
        "A data subject request is due soon",
        "A data subject request must be handled by {due_at} (UTC), the deadline set by the personal data \
         protection law. Answer it, or extend it if the law allows, in the data subject requests (request \
         {request}).",
        "Data subject request due {due_at}",
    ),
);

/// Một yêu cầu của chủ thể dữ liệu đã quá hạn luật định.
pub(crate) const PRIVACY_REQUEST_OVERDUE: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_overdue",
        "A data subject request is overdue",
        "A data subject request passed its legal deadline at {due_at} (UTC) without being handled. Handle it now \
         in the data subject requests (request {request}).",
        "Data subject request overdue",
    ),
);

/// Một lần báo bắt buộc về vi phạm dữ liệu cá nhân (báo cơ quan trong 72 giờ, báo chủ thể) sắp tới hạn.
pub(crate) const PRIVACY_BREACH_DUE_SOON: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_breach_due_soon",
        "A personal data breach must be reported soon",
        "A notification the law requires for a personal data breach is due by {due_at} (UTC). Send it and record \
         it in the breach register (breach {breach}).",
        "Breach notification due {due_at}",
    ),
);

/// Một lần báo bắt buộc về vi phạm dữ liệu cá nhân đã quá hạn.
pub(crate) const PRIVACY_BREACH_OVERDUE: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_breach_overdue",
        "A personal data breach notification is overdue",
        "A notification the law requires for a personal data breach passed its deadline at {due_at} (UTC). Send \
         it now and record it in the breach register (breach {breach}).",
        "Breach notification overdue",
    ),
);

/// Nhân sự nền tảng xin vào dữ liệu của khách (module `auth`): báo người duyệt được (bảo mật, không tắt được) để yêu
/// cầu không hết hạn mà không ai thấy.
pub(crate) const SUPPORT_ACCESS_REQUESTED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.support_access_requested",
        "Platform support asks to enter your workspace",
        "{staff} of platform support asks to enter this workspace's data (scope `{scope}`, for {hours} hours). \
         Reason given: \"{reason}\". Ticket: {ticket}. Approve or reject it in the approval requests before \
         {expires_at} (UTC); if nobody decides, the request lapses.",
        "Support asks for access",
    ),
);

/// Mail tổng hợp các email giao dịch đang gom của một người (cài đặt `digest` của người đó).
pub(crate) const DIGEST: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.digest",
        "{count} new notifications",
        "Here are the notifications you received since the last summary:\n\n{items}",
        "{count} new notifications",
    ),
)
.sample(r#"{"count": "2", "items": "- Order DH001 shipped\n- Invoice INV-7 is ready"}"#);

/// Loại máy chủ tự gửi khi việc xảy ra (job xong, đăng nhập khẩn cấp, mật khẩu đổi, hạn luật định, yêu cầu hỗ trợ, mail
/// tổng hợp): không gửi tay được (`POST /messages`, tool MCP). Câu chữ của chúng nói như hệ thống ("mật khẩu của bạn vừa
/// đổi…"), nên người giữ `notifications.send` gửi tay được thì giả được tin bảo mật kèm link lừa đảo tới bất kỳ ai.
pub(crate) const AUTOMATIC: [NotificationKind; 10] = [
    JOB_FINISHED,
    EMERGENCY_SIGN_IN,
    DIGEST,
    PASSWORD_CHANGED,
    PRIVACY_REQUEST_DUE_SOON,
    PRIVACY_REQUEST_OVERDUE,
    PRIVACY_BREACH_DUE_SOON,
    PRIVACY_BREACH_OVERDUE,
    SUPPORT_ACCESS_REQUESTED,
    PLATFORM_SECURITY_NOTICE,
];

/// `true` khi `key` là loại máy chủ tự gửi ([`AUTOMATIC`]).
pub(crate) fn is_automatic(key: &str) -> bool {
    AUTOMATIC.iter().any(|kind| kind.key() == key)
}

#[derive(Default)]
pub(crate) struct Kinds(RwLock<BTreeMap<&'static str, NotificationKind>>);

/// `true` khi `key` có dạng `<module>.<loại>` (chữ thường, số, `_`, ngăn bằng `.`).
fn valid_key(key: &str) -> bool {
    key.len() <= 100
        && key.contains('.')
        && key.split('.').all(|part| {
            part.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
}

impl Kinds {
    pub(crate) fn declare(&self, kind: NotificationKind) -> Result<(), Error> {
        let key = kind.key();
        if !valid_key(key) {
            return Err(Error::internal(format!(
                "notification kind `{key}` must be `<module>.<name>` in snake_case"
            )));
        }
        if kind.channels.is_empty() {
            return Err(Error::internal(format!("notification kind `{key}` has no channel")));
        }
        // Khoá hỏng (luồng khác panic khi đang giữ) vẫn dùng được dữ liệu bên trong.
        let mut kinds = self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if kinds.contains_key(key) {
            return Err(Error::internal(format!("notification kind `{key}` is declared twice")));
        }
        kinds.insert(key, kind);
        Ok(())
    }

    pub(crate) fn get(&self, key: &str) -> Option<NotificationKind> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).copied()
    }

    /// Mọi loại, theo thứ tự khoá.
    pub(crate) fn all(&self) -> Vec<NotificationKind> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).values().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn khai_trung_hay_sai_dang_la_loi() {
        let kinds = Kinds::default();
        kinds.declare(PLATFORM_NOTICE).unwrap();
        assert!(kinds.declare(PLATFORM_NOTICE).is_err());
        let bad = NotificationKind::new(
            Category::Transactional,
            &[Channel::Email],
            NotificationTemplate::new("NoModule", "t", "b", "s"),
        );
        assert!(kinds.declare(bad).is_err());
        assert_eq!(kinds.all().len(), 1);
        assert!(kinds.get("notifications.platform_notice").is_some());
    }
}
