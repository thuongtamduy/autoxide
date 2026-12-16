//! Sổ loại thông báo: module khác khai qua `Notifier::declare` trong `Module::start` của chúng — SAU
//! khi `notifications` đã khởi động — nên sổ dùng chung (`Arc`) và khoá đọc / ghi bên trong.

use std::collections::BTreeMap;
use std::sync::RwLock;

use autoxide_kernel::error::{Error, FieldError};

use crate::api::{Category, Channel, NotificationKind, NotificationTemplate};

/// Loại thông báo của nền tảng gửi tới quản trị viên mọi khách (giao dịch: tắt được). Chỉ job của
/// `POST /platform-notices` gửi; câu chữ là `{title}` / `{body}` tuỳ ý, nên chỉ máy chủ gửi (không gửi tay) và
/// khách không thay mẫu (`crate::custom::locked`).
pub(crate) const PLATFORM_NOTICE: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new("notifications.platform_notice", "{title}", "{body}", "{title}"),
)
.server_only();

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
).server_only();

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
)
.server_only();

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
).server_only();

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
).server_only();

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
).server_only();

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
).server_only();

/// Chủ thể dữ liệu không có tài khoản xin lại link yêu cầu bằng email (module `privacy`): thư tới đúng địa chỉ người đó
/// gõ, mang link (trang của khách, đã điền token). Nhóm bảo mật: thư mang quyền gửi yêu cầu thay người đó, không tắt được;
/// `privacy` đã giới hạn số thư mỗi địa chỉ mỗi ngày. `{page}` chứa token: chỉ nằm trong tin gửi đi (cột `params`, không
/// trả ra ngoài, xoá theo hạn lưu).
pub(crate) const PRIVACY_REQUEST_LINK: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_link",
        "Your link to your personal data requests",
        "You asked for a link to make requests about your personal data (to see, correct or delete it, among \
         others) or to see where your requests stand. Open it before {expires_at} (UTC):\n\n{page}\n\nIf you did \
         not ask for it, ignore this mail: nothing happens without the link. Do not forward it: whoever holds it can \
         make requests in your name.",
        "Personal data request link",
    ),
).server_only();

/// Như [`PRIVACY_REQUEST_LINK`] khi khách chưa đặt trang nhận link (`privacy.link.subject_request`): thư mang token.
pub(crate) const PRIVACY_REQUEST_TOKEN: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::Email],
    NotificationTemplate::new(
        "notifications.privacy_request_token",
        "Your token for your personal data requests",
        "You asked for a way to make requests about your personal data (to see, correct or delete it, among \
         others) or to see where your requests stand. Use this token before {expires_at} (UTC) where the sender \
         asks for it:\n\n{token}\n\nIf you did not ask for it, ignore this mail: nothing happens without the token. \
         Do not forward it: whoever holds it can make requests in your name.",
        "Personal data request token",
    ),
).server_only();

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
).server_only();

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
).server_only();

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
).server_only();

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
.sample(r#"{"count": "2", "items": "- Order DH001 shipped\n- Invoice INV-7 is ready"}"#)
.server_only();

// Sự cố cần quản trị biết (`crate::incidents`): chỉ mang mã / ID, không địa chỉ email, nội dung hay tên file.

/// Máy chủ tắt một webhook endpoint (module `webhooks`): gửi liên tục hỏng, hay người chịu trách nhiệm mất quyền.
pub(crate) const WEBHOOK_PAUSED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.webhook_paused",
        "A webhook endpoint was turned off",
        "The server turned off the webhook endpoint {endpoint} ({origin}), reason: {reason}. Events are no longer sent to it. Fix the receiving side or its owner, then turn it on again and recover the failed deliveries in the webhook settings.",
        "Webhook endpoint turned off",
    ),
).server_only();

/// Máy quét virus thấy mã độc trong một file (module `files`); file bị cách ly. Bảo mật: không tắt được.
pub(crate) const FILE_INFECTED: NotificationKind = NotificationKind::new(
    Category::Security,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.file_infected",
        "Malware found in an uploaded file",
        "The virus scanner found {threat} in an uploaded file (file {file}) and quarantined it: nobody can download it. Check who uploaded it, then delete it in the files list. Other infected files in the same hour are not announced again; look for quarantined files.",
        "Malware found in a file",
    ),
).server_only();

/// Một địa chỉ mail bị đưa vào danh sách chặn (module `mail`) vì dội nhiều lần hay bị báo spam.
pub(crate) const MAIL_SUPPRESSED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "notifications.mail_suppressed",
        "A mail address was suppressed",
        "Mail to one of this workspace's addresses is no longer sent, reason: {reason} (record {bounce}). See the mail suppression list; take the address off only once the cause is fixed. Other addresses suppressed in the same hour are not announced again.",
        "Mail address suppressed",
    ),
).server_only();

/// Mọi loại `notifications` tự khai (`Module::start` khai đúng danh sách này). Mọi loại đều chỉ máy chủ gửi
/// (`server_only`): câu chữ của chúng nói như hệ thống ("mật khẩu của bạn vừa đổi…", lời nền tảng), nên người giữ
/// `notifications.send` gửi tay được thì giả được tin hệ thống kèm link lừa đảo tới bất kỳ ai.
pub(crate) const BUILT_IN: [NotificationKind; 16] = [
    PLATFORM_NOTICE,
    PLATFORM_SECURITY_NOTICE,
    JOB_FINISHED,
    EMERGENCY_SIGN_IN,
    DIGEST,
    PASSWORD_CHANGED,
    PRIVACY_REQUEST_DUE_SOON,
    PRIVACY_REQUEST_OVERDUE,
    PRIVACY_BREACH_DUE_SOON,
    PRIVACY_BREACH_OVERDUE,
    PRIVACY_REQUEST_LINK,
    PRIVACY_REQUEST_TOKEN,
    SUPPORT_ACCESS_REQUESTED,
    WEBHOOK_PAUSED,
    FILE_INFECTED,
    MAIL_SUPPRESSED,
];

/// Lỗi trường `kind` khi gửi tay một loại chỉ máy chủ gửi.
pub(crate) fn server_only_field() -> FieldError {
    FieldError::new(
        "kind",
        "automatic",
        "is sent by the server itself when the event happens; it cannot be sent by hand",
    )
}

/// Lỗi khi gửi tay (hay gửi lại tin gửi tay) một loại chỉ máy chủ gửi.
pub(crate) fn server_only_refused() -> Error {
    Error::validation(vec![server_only_field()])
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
        if kind.consent.is_some() && kind.category == Category::Security {
            return Err(Error::internal(format!(
                "notification kind `{key}` is a security kind: it cannot require consent"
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
