//! Permission của module `analytics`: `<module>.<việc>`.

use autoxide_kernel::access::{Permission, ScopedPermission};

// Theo nút (bước 34): xem số liệu của website của nút trong phạm vi.
pub(crate) const ANALYTICS_READ: ScopedPermission = ScopedPermission::new(
    "analytics.read",
    "See the visit reports (pages, sources, campaigns, objects, funnels) of the websites in your \
     scope.",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![ANALYTICS_READ.permission()]
}
