//! Permission của module `customers`: `<module>.<việc>`. Handler REST gọi `principal.may_attempt(&…)` rồi
//! kiểm phạm vi theo nút của hồ sơ (`require_at`, bước 34); tool MCP khai `.requires(…)`.
//!
//! Người mua KHÔNG cần permission (như `orders`): tài khoản người mua
//! (`Realm::Customer`) đăng nhập được nhưng không có permission nào, nên đường `/me` chỉ cần đăng
//! nhập và chỉ chạm hồ sơ của chính người đó. Bỏ `customers.self` của đặc tả.

use autoxide_kernel::access::{Permission, Principal, ScopedPermission};

pub(crate) const READ: ScopedPermission = ScopedPermission::new(
    "customers.read",
    "See customer profiles in your scope with masked phone and email, purchase history and groups.",
);

pub(crate) const MANAGE: ScopedPermission = ScopedPermission::new(
    "customers.manage",
    "Register customers at the counter by phone number and edit customer profiles in your scope.",
);

pub(crate) const CONTACT_REVEAL: ScopedPermission = ScopedPermission::new(
    "customers.contact.reveal",
    "See the full phone number and email of customers in your scope; every look is audited.",
);

pub(crate) const SEGMENTS_MANAGE: ScopedPermission = ScopedPermission::new(
    "customers.segments.manage",
    "Create, change and delete customer groups and their rules, and add or remove members.",
);

pub(crate) const LOYALTY_MANAGE: Permission = Permission::new(
    "customers.loyalty.manage",
    "Set the loyalty program: earning and redeeming rules, membership tiers and voucher rewards.",
);

pub(crate) const LOYALTY_ADJUST: ScopedPermission = ScopedPermission::new(
    "customers.loyalty.adjust",
    "Add or remove loyalty points of customers in your scope by hand, with a reference and a reason.",
);

pub(crate) const ENGAGEMENT_MANAGE: Permission = Permission::new(
    "customers.engagement.manage",
    "Set abandoned cart reminders and referral rewards.",
);

pub(crate) const STORED_VALUE_MANAGE: Permission = Permission::new(
    "customers.stored_value.manage",
    "Issue, look up and void gift cards and change customers' store credit (only when gift cards or store credit are turned on).",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        READ.permission(),
        MANAGE.permission(),
        CONTACT_REVEAL.permission(),
        SEGMENTS_MANAGE.permission(),
        LOYALTY_MANAGE,
        LOYALTY_ADJUST.permission(),
        ENGAGEMENT_MANAGE,
        STORED_VALUE_MANAGE,
    ]
}

/// Người gọi giữ `permission` ở đâu đó, CHƯA xét xác nhận lại (step-up): chỉ để chọn giữa quyền rộng và quyền hẹp.
/// Nhánh được chọn kiểm tiếp bằng `may_attempt` / `scope` / `require_at`, nên phiên cũ cần xác nhận lại nhận
/// `step_up_required` thay vì lặng lẽ rơi xuống quyền hẹp hơn.
pub(crate) fn holds(principal: &Principal, permission: &ScopedPermission) -> bool {
    // scoped-check: chỉ chọn nhánh quyền; nhánh được chọn kiểm tiếp theo nút (`scope` / `require_at`).
    principal.has(&permission.permission())
}
