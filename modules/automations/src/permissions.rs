//! Permission của module `automations`: `<module>.<việc>`.

use autoxide_kernel::access::{Permission, ScopedPermission};

// Theo nút (bước 34): luật thuộc một nút; người có quyền ở nút / nhánh thấy luật của nút đó.
pub(crate) const AUTOMATIONS_READ: ScopedPermission = ScopedPermission::new(
    "automations.read",
    "See the automation rules and their runs in your scope, and the triggers and actions you may use.",
);

pub(crate) const AUTOMATIONS_MANAGE: ScopedPermission = ScopedPermission::new(
    "automations.manage",
    "Create, change, enable, disable and delete automation rules in your scope. A rule's actions run \
     with the current permissions of its author.",
);

pub(crate) const AUTOMATIONS_RUN: ScopedPermission = ScopedPermission::new(
    "automations.run",
    "Run automation rules of your scope by hand, retry failed runs and decide on steps that wait for \
     approval (deciding also needs the step's own permission).",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        AUTOMATIONS_READ.permission(),
        AUTOMATIONS_MANAGE.permission(),
        AUTOMATIONS_RUN.permission(),
    ]
}
