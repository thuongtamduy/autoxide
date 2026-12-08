//! Mọi lý do `auth` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong `Manifest::cross_tenant`
//! để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Job dọn định kỳ (một job mỗi database) xoá dữ liệu đăng nhập hết hạn của mọi khách.
pub(crate) const CLEANUP: CrossTenant = CrossTenant::new(
    "auth.cleanup",
    "The cleanup schedule (one job per database) deletes expired sign-in data of every tenant: refresh tokens, \
     sign-in challenges, one-time tokens of password resets and email checks, invitations, passkey ceremonies, \
     OAuth tokens, clients and exchanged grants, view-as consents and sessions.",
);

/// Job quét lần kích hoạt role hết hạn của mọi khách trên một database, rồi ghi ở khách của từng lần.
pub(crate) const ROLE_ACTIVATIONS: CrossTenant = CrossTenant::new(
    "auth.role_activations",
    "The role activation schedule (one job per database) finds the activations of every tenant that ended or \
     waited too long for approval, then expires each one in the tenant it belongs to.",
);

/// Rào quyền nằm ở database điều khiển, mỗi dòng mang khách BỊ rào (không phải khách đọc).
pub(crate) const GUARDRAILS: CrossTenant = CrossTenant::new(
    "auth.guardrails",
    "Guardrails live on the control database under the tenant they limit: applying the guardrails of a tenant's \
     ancestors, checking the ones a parent set for its children and carrying them to a split tenant read rows of \
     several tenants.",
);

/// Mọi lý do, cho `Manifest::cross_tenant`.
pub(crate) fn all() -> [CrossTenant; 3] {
    [CLEANUP, ROLE_ACTIVATIONS, GUARDRAILS]
}
