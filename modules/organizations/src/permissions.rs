//! Permission của module `organizations`. Ba permission về nút áp theo độ sâu (`scoped`): người có
//! `subtree` ở một vùng chỉ thấy và sửa các nút trong vùng đó. Với nút, độ sâu `own` hiểu như
//! `unit` (nút không có người sở hữu).

use autoxide_kernel::access::{Permission, ScopedPermission};

pub(crate) const UNITS_READ: ScopedPermission = ScopedPermission::new(
    "organizations.units.read",
    "See the organization units in your scope and their unit types.",
);

pub(crate) const UNITS_WRITE: ScopedPermission = ScopedPermission::new(
    "organizations.units.write",
    "Create, rename, retype and move organization units in your scope. A new unit waits for approval \
     unless you can also manage units there.",
);

pub(crate) const UNITS_MANAGE: ScopedPermission = ScopedPermission::new(
    "organizations.units.manage",
    "Approve, reject, suspend, archive and reactivate organization units in your scope. A suspended or \
     archived unit and everything below it can no longer be written to.",
);

pub(crate) const TYPES_MANAGE: Permission = Permission::new(
    "organizations.types.manage",
    "Create, rename and delete the unit types of the tenant (store, warehouse, region…).",
);

pub(crate) const SETTINGS_WRITE: ScopedPermission = ScopedPermission::new(
    "organizations.settings.write",
    "Set and clear the settings of the organization units in your scope (time zone, currency, \
     language…); units below inherit them unless they set their own.",
);

/// Nhóm nút cho báo cáo. Không `scoped`: chỉ cấp ở độ sâu `tenant`, vì nhóm vắt
/// qua nhiều nhánh. Nhóm không cấp quyền gì.
pub(crate) const GROUPS_MANAGE: Permission = Permission::new(
    "organizations.groups.manage",
    "Create, rename and delete unit groups (any units of the tenant, e.g. \"stores in the \
     north\") and choose their units. Groups only filter and group reports; they grant nothing.",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        UNITS_READ.permission(),
        UNITS_WRITE.permission(),
        UNITS_MANAGE.permission(),
        TYPES_MANAGE,
        SETTINGS_WRITE.permission(),
        GROUPS_MANAGE,
    ]
}
