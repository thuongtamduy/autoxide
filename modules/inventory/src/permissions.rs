//! Permission của module `inventory`: `<module>.<việc>`. Mọi permission theo nút (bước 34): độ
//! sâu `unit` / `subtree` = kho của nút / nhánh; `tenant` = mọi kho của khách. Handler REST gọi
//! `principal.may_attempt(&…)` rồi service kiểm phạm vi ở nút kho (`require_at` / `require_write_at`);
//! tool MCP khai `.requires(…)`.

use autoxide_kernel::access::{Permission, Principal, ScopedPermission};

pub(crate) const READ: ScopedPermission = ScopedPermission::new(
    "inventory.read",
    "See stock levels, the movement ledger, lots and the stock valuation of warehouses in your scope.",
);

pub(crate) const ADJUST: ScopedPermission = ScopedPermission::new(
    "inventory.adjust",
    "Adjust stock with a reason, apply stock counts and release stuck reservations in your scope.",
);

pub(crate) const RECEIVE: ScopedPermission = ScopedPermission::new(
    "inventory.receive",
    "Receive goods into warehouses in your scope (goods receipts).",
);

pub(crate) const TRANSFER: ScopedPermission = ScopedPermission::new(
    "inventory.transfer",
    "Ship stock transfers from, and receive them into, warehouses in your scope.",
);

pub(crate) const COUNT: ScopedPermission = ScopedPermission::new(
    "inventory.count",
    "Open stock counts and enter counted quantities in your scope.",
);

pub(crate) const RESERVATIONS_READ: ScopedPermission = ScopedPermission::new(
    "inventory.reservations.read",
    "See stock reservations of orders sold by units in your scope.",
);

pub(crate) const SETTINGS_MANAGE: ScopedPermission = ScopedPermission::new(
    "inventory.settings.manage",
    "Set reorder points, which warehouses serve a store and how a store picks warehouses.",
);

pub(crate) const PURCHASING_READ: ScopedPermission = ScopedPermission::new(
    "inventory.purchasing.read",
    "See suppliers, purchase orders and supplier returns in your scope.",
);

pub(crate) const PURCHASING_MANAGE: ScopedPermission = ScopedPermission::new(
    "inventory.purchasing.manage",
    "Manage suppliers, purchase orders and supplier returns in your scope.",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        READ.permission(),
        ADJUST.permission(),
        RECEIVE.permission(),
        TRANSFER.permission(),
        COUNT.permission(),
        RESERVATIONS_READ.permission(),
        SETTINGS_MANAGE.permission(),
        PURCHASING_READ.permission(),
        PURCHASING_MANAGE.permission(),
    ]
}

/// Người gọi giữ `permission` ở đâu đó, CHƯA xét xác nhận lại (step-up): chỉ để chọn giữa quyền rộng và quyền hẹp.
/// Nhánh được chọn kiểm tiếp bằng `may_attempt` / `scope` / `require_at`, nên phiên cũ cần xác nhận lại nhận
/// `step_up_required` thay vì lặng lẽ rơi xuống quyền hẹp hơn.
pub(crate) fn holds(principal: &Principal, permission: &ScopedPermission) -> bool {
    // scoped-check: chỉ chọn nhánh quyền; nhánh được chọn kiểm tiếp theo nút (`scope` / `require_at`).
    principal.has(&permission.permission())
}
