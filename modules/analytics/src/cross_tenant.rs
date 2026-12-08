//! Mọi lý do `analytics` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở
//! đây; mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Job gộp (một job mỗi database) tìm khách có sự kiện thô rồi gộp trong ngữ cảnh của từng khách.
pub(crate) const ROLLUP: CrossTenant = CrossTenant::new(
    "analytics.rollup",
    "The rollup schedule (one job per database) finds the tenants with raw events on that database, then computes \
     the daily figures of each one in its own tenant.",
);

/// Job dọn theo hạn lưu (một job mỗi database, cả khi module tắt): hạn lưu là của cả bản cài.
pub(crate) const CLEANUP: CrossTenant = CrossTenant::new(
    "analytics.cleanup",
    "The retention schedule (one job per database, also while the module is turned off) deletes the raw events, \
     daily figures, day keys and rate counters of every tenant that are older than the installation's retention.",
);

/// Mọi lý do của module, cho `Manifest::cross_tenant`.
pub(crate) const ALL: [CrossTenant; 2] = [ROLLUP, CLEANUP];
