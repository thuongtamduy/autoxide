//! Permission của module `webhooks`.

use autoxide_kernel::access::Permission;

// `scoped`: người quản lý một nhánh chỉ tạo / thấy webhook của nhánh mình, webhook đó chỉ nhận event của nhánh.
pub(crate) const WEBHOOKS_MANAGE: Permission = Permission::new(
    "webhooks.manage",
    "Create, change and delete webhook endpoints and see their deliveries. An endpoint receives \
     every event it subscribes to, including users' personal data: give it to administrators \
     only. Granted for one unit, it manages that unit's endpoints, which receive only that \
     unit's events.",
)
.scoped();

pub(crate) fn all() -> Vec<Permission> {
    vec![WEBHOOKS_MANAGE]
}
