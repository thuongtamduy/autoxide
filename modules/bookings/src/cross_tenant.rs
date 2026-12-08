//! Mọi lý do `bookings` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant`. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.
//!
//! Cả hai là lịch chạy một lần cho cả database (không có khách): việc tới hạn nằm rải ở mọi khách trên database đó —
//! tìm bằng một lượt quét mọi khách, rồi xử lý từng lịch trong ngữ cảnh của đúng khách sở hữu nó (cùng lý do cho lượt
//! quét và cho việc mở khách đó).

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch mỗi phút: trả chỗ của lịch đặt đang giữ tạm đã quá hạn giữ.
pub(crate) const EXPIRE_HOLDS: CrossTenant = CrossTenant::new(
    "bookings.expire_holds",
    "Release the held bookings of every tenant whose hold has run out, each in the tenant it belongs to.",
);

/// Lịch 5 phút: nhắc khách trước giờ hẹn (24 giờ, 2 giờ) cho lịch đã xác nhận.
pub(crate) const SEND_REMINDERS: CrossTenant = CrossTenant::new(
    "bookings.send_reminders",
    "Find the confirmed bookings of every tenant due for a reminder, then remind each one in the tenant it \
     belongs to.",
);

/// Mọi lý do của module (khai trong `Manifest::cross_tenant`).
pub(crate) const ALL: [CrossTenant; 2] = [EXPIRE_HOLDS, SEND_REMINDERS];
