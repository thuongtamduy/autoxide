//! Permission của module `support`. Mọi permission theo nút (bước 34): nhân viên thấy phiếu của
//! nút mình và nhánh dưới. Người mua (tài khoản `customer`) không có permission nào: các endpoint
//! `/me/…` chỉ cần đăng nhập và chỉ chạm phiếu của chính người gọi.

use autoxide_kernel::access::{Permission, ScopedPermission};

pub(crate) const TICKETS_READ: ScopedPermission = ScopedPermission::new(
    "support.tickets.read",
    "See the support tickets of the units in your scope, with their messages and internal notes.",
);

pub(crate) const TICKETS_REPLY: ScopedPermission = ScopedPermission::new(
    "support.tickets.reply",
    "Answer support tickets in your scope, add internal notes, open tickets for customers, and \
     change status, priority, category or assignee.",
);

pub(crate) const TICKETS_MANAGE: ScopedPermission = ScopedPermission::new(
    "support.tickets.manage",
    "Hide messages of support tickets in your scope and hand tickets over as consumer complaints \
     or to the platform.",
);

pub(crate) const SETTINGS_MANAGE: ScopedPermission = ScopedPermission::new(
    "support.settings.manage",
    "Change support policies, teams, saved replies and routing rules of the units in your scope.",
);

pub(crate) const AUTO_REPLY_MANAGE: ScopedPermission = ScopedPermission::new(
    "support.auto_reply.manage",
    "Approve saved replies for automatic answers, try the automatic answer and read its log.",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        TICKETS_READ.permission(),
        TICKETS_REPLY.permission(),
        TICKETS_MANAGE.permission(),
        SETTINGS_MANAGE.permission(),
        AUTO_REPLY_MANAGE.permission(),
    ]
}
