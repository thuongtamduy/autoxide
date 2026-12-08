//! Permission của module `bookings`: `<module>.<việc>`, đều theo nút (bước 34). Handler REST và
//! tool MCP kiểm qua service.

use autoxide_kernel::access::{Permission, Principal, ScopedPermission};

/// Quản lý lịch đặt của nút: xem mọi lịch, đặt hộ khách, xác nhận, check-in, vắng mặt, huỷ, đổi giờ.
pub(crate) const BOOKINGS_MANAGE: ScopedPermission = ScopedPermission::new(
    "bookings.manage",
    "See and manage every booking of the unit: book for customers, confirm, check in, mark no-shows, \
     cancel and reschedule.",
);

/// Chỉ xem mọi lịch đặt của nút (lễ tân, báo cáo).
pub(crate) const BOOKINGS_READ: ScopedPermission =
    ScopedPermission::new("bookings.read", "See every booking of the unit, without changing them.");

/// Nhân viên: xem lịch của chính mình (tài nguyên gắn với tài khoản), check-in, xong, vắng mặt.
pub(crate) const BOOKINGS_STAFF: ScopedPermission = ScopedPermission::new(
    "bookings.staff",
    "See your own appointments (resources linked to your account), check customers in, mark them \
     done or no-show.",
);

/// Dịch vụ, nhân viên / phòng / thiết bị, lịch làm việc và ngày nghỉ.
pub(crate) const SERVICES_MANAGE: ScopedPermission = ScopedPermission::new(
    "bookings.services.manage",
    "Manage bookable services, staff, rooms and equipment, their weekly schedules and exceptions.",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        BOOKINGS_MANAGE.permission(),
        BOOKINGS_READ.permission(),
        BOOKINGS_STAFF.permission(),
        SERVICES_MANAGE.permission(),
    ]
}

/// Người gọi giữ `permission` ở đâu đó, CHƯA xét xác nhận lại (step-up): chỉ để chọn giữa quyền rộng và quyền hẹp.
/// Nhánh được chọn kiểm tiếp bằng `may_attempt` / `scope` / `require_at`, nên phiên cũ cần xác nhận lại nhận
/// `step_up_required` thay vì lặng lẽ rơi xuống quyền hẹp hơn.
pub(crate) fn holds(principal: &Principal, permission: &ScopedPermission) -> bool {
    // scoped-check: chỉ chọn nhánh quyền; nhánh được chọn kiểm tiếp theo nút (`scope` / `require_at`).
    principal.has(&permission.permission())
}
