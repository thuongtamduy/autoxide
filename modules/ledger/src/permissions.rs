//! Permission của module `ledger`. Mọi permission theo phạm vi nút: người có quyền ở nhánh X chỉ
//! thấy và ghi sổ của các nút trong nhánh X.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const READ: ScopedPermission = ScopedPermission::new(
    "ledger.read",
    "See the books, accounts, balances, entries and periods of the units in your scope.",
);

pub(crate) const POST: ScopedPermission = ScopedPermission::new(
    "ledger.post",
    "Post manual entries to the books of the units in your scope.",
)
.with_risk(Risk::Money);

pub(crate) const REVERSE: ScopedPermission = ScopedPermission::new(
    "ledger.reverse",
    "Reverse entries in the books of the units in your scope.",
)
.with_risk(Risk::Money);

pub(crate) const ACCOUNTS_MANAGE: ScopedPermission = ScopedPermission::new(
    "ledger.accounts_manage",
    "Open books and accounts, set account floors, names and codes, close accounts, in your scope.",
)
.with_risk(Risk::Money);

pub(crate) const PERIODS_CLOSE: ScopedPermission = ScopedPermission::new(
    "ledger.periods_close",
    "Close accounting periods of the books in your scope (cannot be undone).",
)
.with_risk(Risk::Money);

pub(crate) const PAYMENTS_CREATE: ScopedPermission = ScopedPermission::new(
    "ledger.payments_create",
    "Create payments through the payment partners for the units in your scope.",
)
.with_risk(Risk::Money);

pub(crate) const REFUNDS_CREATE: ScopedPermission = ScopedPermission::new(
    "ledger.refunds_create",
    "Refund payments received by the units in your scope.",
)
.with_risk(Risk::Money);

pub(crate) const RECONCILE: Permission = Permission::new(
    "ledger.reconcile",
    "Run reconciliations with partner statements and resolve the differences found.",
)
.with_risk(Risk::Money);

pub(crate) const SETTINGS_MANAGE: ScopedPermission = ScopedPermission::new(
    "ledger.settings_manage",
    "Set the money-flow mode, hold days and partners, and register bank accounts, for the units in \
     your scope.",
)
.with_risk(Risk::Money);

pub(crate) const PAYOUTS_CREATE: ScopedPermission = ScopedPermission::new(
    "ledger.payouts_create",
    "Pay sellers in your scope their available balance through the payout partner.",
)
.with_risk(Risk::Money);

pub(crate) const HOLDS_RELEASE: ScopedPermission = ScopedPermission::new(
    "ledger.holds_release",
    "Release held seller money before the return window ends, in the books of your scope.",
)
.with_risk(Risk::Money);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        READ.permission(),
        POST.permission(),
        REVERSE.permission(),
        ACCOUNTS_MANAGE.permission(),
        PERIODS_CLOSE.permission(),
        PAYMENTS_CREATE.permission(),
        REFUNDS_CREATE.permission(),
        RECONCILE,
        SETTINGS_MANAGE.permission(),
        PAYOUTS_CREATE.permission(),
        HOLDS_RELEASE.permission(),
    ]
}
