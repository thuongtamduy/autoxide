//! Permission của module `webhooks`.

use autoxide_kernel::access::{Permission, Risk};

pub(crate) const WEBHOOKS_MANAGE: Permission = Permission::new(
    "webhooks.manage",
    "Create, change and delete webhook endpoints and see their deliveries. An endpoint receives \
     every event it subscribes to, including users' personal data: give it to administrators \
     only.",
)
// Điểm nhận webhook là một chương trình nhận dữ liệu cá nhân: trao permission này (role, lời mời) và trỏ điểm nhận tới
// nơi mới đều là trao quyền xem dữ liệu nhạy cảm — đòi phiên vừa xác nhận lại (bước 54 P5).
.with_risk(Risk::SensitiveData);

pub(crate) fn all() -> Vec<Permission> {
    vec![WEBHOOKS_MANAGE]
}
