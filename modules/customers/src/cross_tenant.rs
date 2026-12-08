//! Mọi lý do `customers` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant`. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.
//!
//! Đều là lịch chạy một lần cho cả database (không có khách): tìm khách có việc bằng một lượt quét mọi khách, rồi
//! làm việc trong ngữ cảnh của đúng khách đó (cùng lý do cho lượt quét và cho việc mở khách).

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch hằng ngày: hết hạn lô điểm.
pub(crate) const EXPIRE_POINTS: CrossTenant = CrossTenant::new(
    "customers.expire_points",
    "Find the tenants with a loyalty program, then expire the loyalty points past their validity in each one.",
);

/// Lịch 5 phút: trả điểm đang giữ cho đơn chưa trả đã quá hạn giữ.
pub(crate) const RELEASE_EXPIRED_HOLDS: CrossTenant = CrossTenant::new(
    "customers.release_expired_holds",
    "Find the tenants with loyalty points held past their hold, then release them in each one.",
);

/// Lịch hằng ngày: xét lại hạng thành viên.
pub(crate) const EVALUATE_TIERS: CrossTenant = CrossTenant::new(
    "customers.evaluate_tiers",
    "Find the tenants with a loyalty program, then evaluate the membership tiers of their customers in each one.",
);

/// Lịch 5 phút: thẻ quà tặng / số dư (chỗ giữ quá hạn, thẻ hết hạn), chỉ khi đã bật.
pub(crate) const STORED_VALUE_SWEEP: CrossTenant = CrossTenant::new(
    "customers.stored_value_sweep",
    "Find the tenants with gift cards, then release the expired holds and expire the gift cards past their date in \
     each one (only when gift cards or store credit are turned on).",
);

/// Lịch mỗi giờ: gom và gửi báo yêu thích (giảm giá, có hàng lại).
pub(crate) const SEND_WISHLIST_ALERTS: CrossTenant = CrossTenant::new(
    "customers.send_wishlist_alerts",
    "Find the tenants with queued wishlist alerts or pending batches, then send them in each one.",
);

/// Lịch hằng ngày: voucher sinh nhật.
pub(crate) const BIRTHDAY_VOUCHERS: CrossTenant = CrossTenant::new(
    "customers.birthday_vouchers",
    "Find the tenants with an active birthday voucher program, then issue the day's birthday vouchers in each one.",
);

/// Lịch hằng đêm: xét lại nhóm khách theo quy tắc.
pub(crate) const EVALUATE_GROUPS: CrossTenant = CrossTenant::new(
    "customers.evaluate_groups",
    "Find the rule-based customer groups of every tenant, then evaluate each one in the tenant it belongs to.",
);

/// Lịch hằng ngày (cả khi module tắt): xoá lượt xem sản phẩm quá hạn giữ của mọi khách.
pub(crate) const PURGE_RECENT_VIEWS: CrossTenant = CrossTenant::new(
    "customers.purge_recent_views",
    "Delete the recently viewed products of every tenant past their retention period (personal data), also while \
     the module is turned off.",
);

/// Mọi lý do của module (khai trong `Manifest::cross_tenant`).
pub(crate) const ALL: [CrossTenant; 8] = [
    EXPIRE_POINTS,
    RELEASE_EXPIRED_HOLDS,
    EVALUATE_TIERS,
    STORED_VALUE_SWEEP,
    SEND_WISHLIST_ALERTS,
    BIRTHDAY_VOUCHERS,
    EVALUATE_GROUPS,
    PURGE_RECENT_VIEWS,
];
