//! Mọi lý do `support` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở
//! đây; mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Job kiểm hạn (một job mỗi database) tìm khách còn phiếu mở rồi đánh dấu quá hạn ở khách của từng phiếu.
pub(crate) const SLA_CHECK: CrossTenant = CrossTenant::new(
    "support.sla_check",
    "The SLA check (one job per database) finds the tenants on that database with open support tickets, then \
     marks the late tickets of each one in its own tenant.",
);

/// Job tự đóng (một job mỗi database) tìm khách có phiếu đã giải quyết rồi đóng phiếu tới hạn ở khách đó.
pub(crate) const AUTO_CLOSE: CrossTenant = CrossTenant::new(
    "support.auto_close",
    "The auto-close schedule (one job per database) finds the tenants on that database with solved support \
     tickets, then closes the ones past their unit's waiting time in their own tenant.",
);

/// Nonce của token form (phiếu của khách vãng lai) không gắn khách: dọn phần hết hạn trên cả database.
pub(crate) const FORM_NONCES: CrossTenant = CrossTenant::new(
    "support.form_nonces",
    "The auto-close schedule also deletes the expired one-time values of the guest ticket form on that database; \
     they belong to no tenant.",
);

/// Mọi lý do của module, cho `Manifest::cross_tenant`.
pub(crate) const ALL: [CrossTenant; 3] = [SLA_CHECK, AUTO_CLOSE, FORM_NONCES];
