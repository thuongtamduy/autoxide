//! Permission của module `webhooks`.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

// `scoped`: người quản lý một nhánh chỉ tạo / thấy webhook của nhánh mình, webhook đó chỉ nhận event của nhánh.
pub(crate) const WEBHOOKS_MANAGE: ScopedPermission = ScopedPermission::new(
    "webhooks.manage",
    "Create, change and delete webhook endpoints and see their deliveries. An endpoint receives \
     every event it subscribes to, including users' personal data: give it to administrators \
     only. Granted for one unit, it manages that unit's endpoints, which receive only that \
     unit's events.",
)
// Điểm nhận webhook là một chương trình nhận dữ liệu cá nhân: trao permission này (role, lời mời) và trỏ điểm nhận tới
// nơi mới đều là trao quyền xem dữ liệu nhạy cảm — đòi phiên vừa xác nhận lại.
.with_risk(Risk::SensitiveData);

pub(crate) fn all() -> Vec<Permission> {
    vec![WEBHOOKS_MANAGE.permission()]
}
