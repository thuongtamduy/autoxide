//! Permission của module `promotions`: `<module>.<việc>`. Handler REST gọi
//! `principal.require(&…)` rồi kiểm phạm vi theo nút của chương trình (`require_at` /
//! `require_write_at`, bước 34); tool MCP khai `.requires(…)`.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const READ: ScopedPermission = ScopedPermission::new(
    "promotions.read",
    "See the promotions, codes, redemptions and statistics in your scope; try carts against them.",
);

pub(crate) const WRITE: ScopedPermission = ScopedPermission::new(
    "promotions.write",
    "Create and change draft promotions in your scope (texts, targets, flash-sale items, tiers).",
);

pub(crate) const PUBLISH: ScopedPermission = ScopedPermission::new(
    "promotions.publish",
    "Turn the promotions in your scope on, pause, resume, end or cancel them; release stuck holds.",
);

pub(crate) const CODES_MANAGE: ScopedPermission = ScopedPermission::new(
    "promotions.codes.manage",
    "Generate, list and export the coupon and claim codes of the promotions in your scope.",
);

pub(crate) const COMPLIANCE: ScopedPermission = ScopedPermission::new(
    "promotions.compliance",
    "Export promotion notices for the authorities and record that they were submitted.",
);

pub(crate) const USE: Permission = Permission::new(
    "promotions.use",
    "As a buyer: see your voucher wallet, save vouchers, enter claim codes, ask for flash-sale \
     reminders.",
);

pub(crate) const VOUCHERS_GRANT: ScopedPermission = ScopedPermission::new(
    "promotions.vouchers.grant",
    "Put a voucher of a promotion in your scope into a user's wallet (with a reason).",
)
.with_risk(Risk::Money);

pub(crate) const FUNDING_MANAGE: ScopedPermission = ScopedPermission::new(
    "promotions.funding.manage",
    "Set who pays for the discount of a promotion (platform, brand, payment partner shares).",
);

pub(crate) const PARTICIPATE: ScopedPermission = ScopedPermission::new(
    "promotions.participate",
    "As a seller: apply to join a platform promotion with your own items.",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        READ.permission(),
        WRITE.permission(),
        PUBLISH.permission(),
        CODES_MANAGE.permission(),
        COMPLIANCE.permission(),
        USE,
        VOUCHERS_GRANT.permission(),
        FUNDING_MANAGE.permission(),
        PARTICIPATE.permission(),
    ]
}
