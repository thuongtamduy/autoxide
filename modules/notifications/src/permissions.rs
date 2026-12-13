//! Permission của module `notifications`. Hộp thư, tuỳ chọn nhận và đăng ký đẩy của chính mình chỉ
//! cần đăng nhập.

use autoxide_kernel::access::{Permission, Risk};

pub(crate) const SEND: Permission = Permission::new(
    "notifications.send",
    "Send security and transactional notifications of a declared kind to people of the tenant.",
)
.with_risk(Risk::Write);

/// Gửi tay tới địa chỉ thô (email, số điện thoại, cc, bcc) thay vì người dùng của khách: thư đi ra người ngoài, mang
/// tên và mẫu của khách — tách khỏi `notifications.send` để người gửi tin cho người trong khách không tự có quyền này.
pub(crate) const EMAIL_EXTERNAL: Permission = Permission::new(
    "notifications.email_external",
    "Send notifications by hand to a raw email address or phone number (recipient, `cc`, `bcc`) instead of a user of \
     the tenant. Needs `notifications.send` too.",
)
.with_risk(Risk::Write);

pub(crate) const MESSAGES_READ: Permission = Permission::new(
    "notifications.messages.read",
    "See the send log of notifications (addresses of recipients included).",
)
.with_risk(Risk::SensitiveData);

pub(crate) const TEMPLATES_MANAGE: Permission = Permission::new(
    "notifications.templates.manage",
    "Replace the default texts of notification kinds for the tenant, and write, publish and roll back \
     notification templates.",
)
.with_risk(Risk::Write);

pub(crate) const TEMPLATES_READ: Permission = Permission::new(
    "notifications.templates.read",
    "See the notification templates of the tenant: drafts, published versions, previews and mail branding.",
)
.with_risk(Risk::Read);

pub(crate) const BRANDING_MANAGE: Permission = Permission::new(
    "notifications.branding.manage",
    "Change the branding of the tenant's HTML emails (name, logo, colors, footer).",
)
.with_risk(Risk::Write);

pub(crate) const PLATFORM_NOTICES_SEND: Permission = Permission::new(
    "notifications.platform_notices.send",
    "Platform staff: send a notice to the admins of every tenant (in-app and email).",
)
.with_risk(Risk::Write);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        SEND,
        EMAIL_EXTERNAL,
        MESSAGES_READ,
        TEMPLATES_MANAGE,
        TEMPLATES_READ,
        BRANDING_MANAGE,
        PLATFORM_NOTICES_SEND,
    ]
}
