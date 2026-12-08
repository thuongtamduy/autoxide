//! Mọi lý do `reporting` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây;
//! mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.
//!
//! Vì sao module này xuyên khách: số liệu báo cáo của cả một cây khách hàng nằm ở kho của khách gốc (bước 34), còn số
//! liệu sinh ra ở database của từng khách trong cây.

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch đẩy số liệu (một job mỗi database) tìm khách có số liệu chưa đẩy trên database đó, rồi đẩy từ khách đó lên kho
/// của khách gốc cây của nó.
pub(crate) const FORWARD_FACTS: CrossTenant = CrossTenant::new(
    "reporting.forward_facts",
    "The forward schedule (one job per database) finds the tenants on that database with report facts not pushed \
     yet, then pushes the facts of each one into the report store of the root tenant of its customer tree.",
);

/// Lịch dọn (một job mỗi database) xoá số liệu cục bộ đã đẩy quá hạn giữ của mọi khách: hạn giữ là của cả bản cài.
pub(crate) const PRUNE_LOCAL: CrossTenant = CrossTenant::new(
    "reporting.prune_local",
    "The prune schedule (one job per database) deletes the local report facts of every tenant on that database that \
     were pushed longer ago than the installation's retention.",
);

/// Đọc báo cáo của một khách mở kho ở khách gốc cây của nó (chỉ phần khách đó được xem).
pub(crate) const TREE_STORE: CrossTenant = CrossTenant::new(
    "reporting.tree_store",
    "The figures of a customer tree are kept in the report store of the tree's root tenant: reading reports and the \
     push lag of a tenant opens its root tenant's store, filtered to what the caller may see.",
);

/// Người quản lý báo cáo xem độ trễ và đẩy lại số liệu của khách cấp dưới trong cây của mình.
pub(crate) const TREE_TENANTS: CrossTenant = CrossTenant::new(
    "reporting.tree_tenants",
    "A report manager sees how far behind each tenant below it in its customer tree is and pushes the facts of one \
     of them again: this opens those tenants (always checked to be in the manager's tree first).",
);

/// Tách / gộp khách đổi cây: job dời số liệu từ kho của khách gốc cũ sang kho của khách gốc mới.
pub(crate) const REHOME: CrossTenant = CrossTenant::new(
    "reporting.rehome",
    "When a split or merge moves part of a tenant to another customer tree, the rehome job moves its figures from \
     the old root tenant's report store to the new one's; when both stores share a database it moves them in one \
     transaction across the two root tenants.",
);

pub(crate) fn all() -> [CrossTenant; 5] {
    [FORWARD_FACTS, PRUNE_LOCAL, TREE_STORE, TREE_TENANTS, REHOME]
}
