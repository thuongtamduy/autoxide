//! Mọi lý do `idempotency` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở
//! đây; mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Job dọn theo lịch (một job mỗi database) xoá key hết hạn của mọi khách trên database đó.
pub(crate) const CLEANUP: CrossTenant = CrossTenant::new(
    "idempotency.cleanup",
    "The cleanup schedule (one job per database) deletes the expired idempotency keys of every tenant on that \
     database.",
);

/// Mọi lý do của module, cho `Manifest::cross_tenant`.
pub(crate) const ALL: [CrossTenant; 1] = [CLEANUP];
