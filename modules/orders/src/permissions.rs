//! Permission của module `orders`: `<module>.<việc>`. Handler REST gọi `principal.require(&…)` rồi
//! kiểm phạm vi theo nút của bản ghi (`require_at` / `require_write_at`, bước 34); tool MCP khai
//! `.requires(…)`.
//!
//! Người mua KHÔNG cần permission: tài khoản người mua của khách
//! (`Realm::Customer`, bước 34) đăng nhập được nhưng không có permission nào, nên đường `/me/…`
//! chỉ cần đăng nhập và chỉ chạm giỏ / đơn của chính người đó — như sổ địa chỉ của `shipping`.
//! Người mua vãng lai dùng `Cart-Token` / token xem đơn.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const READ: ScopedPermission = ScopedPermission::new(
    "orders.read",
    "See orders, carts and abandoned carts in your scope, with lines, payments and history.",
);

pub(crate) const MANAGE: ScopedPermission = ScopedPermission::new(
    "orders.manage",
    "Move orders in your scope through their lifecycle, request shipments, record manual \
     payments, resend payment links, hand over store pickups.",
);

pub(crate) const REFUND: ScopedPermission = ScopedPermission::new(
    "orders.refund",
    "Refund orders in your scope (through the payment partner when the payment went through it).",
)
.with_risk(Risk::Money);

pub(crate) const RETURNS_MANAGE: ScopedPermission = ScopedPermission::new(
    "orders.returns.manage",
    "Approve, reject and receive return requests in your scope; refunding one also needs `orders.refund`.",
);

pub(crate) const POS_SELL: ScopedPermission = ScopedPermission::new(
    "orders.pos.sell",
    "Sell at the counter of a store in your scope (point of sale).",
);

pub(crate) const POS_SHIFT: ScopedPermission = ScopedPermission::new(
    "orders.pos.shift",
    "Open and close cash register shifts of stores in your scope.",
);

pub(crate) const POS_APPROVE: ScopedPermission = ScopedPermission::new(
    "orders.pos.approve",
    "Approve closing a cash register shift of a store in your scope whose cash difference is above \
     the threshold, and change that threshold (the second person of the cash count).",
)
.with_risk(Risk::Money);

pub(crate) const REVIEWS_MODERATE: ScopedPermission = ScopedPermission::new(
    "orders.reviews.moderate",
    "Reply to, hide (with an allowed reason) and reopen product reviews in your scope; review AI \
     summary drafts.",
);

pub(crate) const RISK_MANAGE: ScopedPermission = ScopedPermission::new(
    "orders.risk.manage",
    "See cash-on-delivery statistics of buyers and manage cash-on-delivery rules and block lists \
     in your scope.",
);

pub(crate) const WARRANTY_MANAGE: ScopedPermission = ScopedPermission::new(
    "orders.warranty.manage",
    "Look up warranties and handle warranty claims in your scope.",
);

pub(crate) const REPORTS_READ: ScopedPermission =
    ScopedPermission::new("orders.reports.read", "See sales reports of your scope.");

pub(crate) const SETTINGS_MANAGE: ScopedPermission = ScopedPermission::new(
    "orders.settings.manage",
    "Manage order policies of nodes in your scope: returns, cancellation, cash on delivery, \
     invoices, pre-orders, store pickup.",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        READ.permission(),
        MANAGE.permission(),
        REFUND.permission(),
        RETURNS_MANAGE.permission(),
        POS_SELL.permission(),
        POS_SHIFT.permission(),
        POS_APPROVE.permission(),
        REVIEWS_MODERATE.permission(),
        RISK_MANAGE.permission(),
        WARRANTY_MANAGE.permission(),
        REPORTS_READ.permission(),
        SETTINGS_MANAGE.permission(),
    ]
}
