//! Permission của module `shipping`: `<module>.<việc>`. Handler REST gọi `principal.require(&…)`
//! rồi kiểm phạm vi theo nút của bản ghi (`require_at` / `require_write_at`, bước 34); tool MCP
//! khai `.requires(…)`. Sổ địa chỉ của chính người mua không cần permission: mọi tài khoản đã
//! đăng nhập (kể cả tài khoản người mua, vốn không có permission — bước 34) chỉ chạm địa chỉ của
//! mình.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const READ: ScopedPermission = ScopedPermission::new(
    "shipping.read",
    "Quote shipping options for a cart in your scope (agents, staff placing orders).",
);

pub(crate) const ADDRESSES_READ: Permission =
    Permission::new("shipping.addresses.read", "See the address books of buyers (customer care).");

pub(crate) const SETTINGS_MANAGE: ScopedPermission = ScopedPermission::new(
    "shipping.settings.manage",
    "Manage shipping zones, methods, rates, pickup points and delivery calendars in your scope.",
);

pub(crate) const CARRIERS_MANAGE: ScopedPermission = ScopedPermission::new(
    "shipping.carriers.manage",
    "Connect carrier accounts in your scope and test them; credentials are never shown back.",
);

pub(crate) const SHIPMENTS_READ: ScopedPermission = ScopedPermission::new(
    "shipping.shipments.read",
    "See the shipments in your scope with parcels, items and tracking history.",
);

pub(crate) const SHIPMENTS_MANAGE: ScopedPermission = ScopedPermission::new(
    "shipping.shipments.manage",
    "Create, book, split, cancel shipments in your scope and update their status by hand.",
);

pub(crate) const COD_READ: Permission = Permission::new(
    "shipping.cod.read",
    "See cash-on-delivery statements of carriers and their discrepancies (accounting, audit).",
);

/// Xem đối soát COD: `shipping.cod.read`, hay `shipping.cod.manage` (người quản lý COD xem được
/// thứ mình xử lý).
pub(crate) fn require_cod_read(
    principal: &autoxide_kernel::access::Principal,
) -> Result<(), autoxide_kernel::error::Error> {
    if principal.has(&COD_MANAGE) {
        return Ok(());
    }
    principal.require(&COD_READ)
}

pub(crate) const COD_MANAGE: Permission = Permission::new(
    "shipping.cod.manage",
    "Import cash-on-delivery statements of carriers and resolve their discrepancies.",
)
.with_risk(Risk::Money);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        READ.permission(),
        ADDRESSES_READ,
        SETTINGS_MANAGE.permission(),
        CARRIERS_MANAGE.permission(),
        SHIPMENTS_READ.permission(),
        SHIPMENTS_MANAGE.permission(),
        COD_READ,
        COD_MANAGE,
    ]
}
