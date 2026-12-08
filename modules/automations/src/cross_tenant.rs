//! Mọi lý do `automations` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở
//! đây; mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Job kiểm lịch (một job mỗi database) tìm luật tới hạn của mọi khách rồi chạy từng luật ở khách của nó.
pub(crate) const TICK: CrossTenant = CrossTenant::new(
    "automations.tick",
    "The schedule check (one job per database) finds the active rules of every tenant on that database whose \
     scheduled time has come, then starts each one in the tenant it belongs to; a rule of a tenant that cannot \
     be opened is put off by an hour through the sweep.",
);

/// Job dọn nhật ký (một job mỗi database, cả khi module tắt): hạn lưu là của cả bản cài.
pub(crate) const PRUNE: CrossTenant = CrossTenant::new(
    "automations.prune",
    "The retention schedule (one job per database, also while the module is turned off) deletes the finished \
     automation runs, their run keys and the old figures of every tenant past the installation's retention.",
);

/// Mọi lý do của module, cho `Manifest::cross_tenant`.
pub(crate) const ALL: [CrossTenant; 2] = [TICK, PRUNE];
