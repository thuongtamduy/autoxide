//! Permission của module `catalog`: `<module>.<việc>`. Handler REST gọi `principal.may_attempt(&…)` (quyền theo nút) hay `principal.require(&…)`
//! rồi kiểm phạm vi theo nút của bản ghi (`require_at` / `require_write_at`, bước 34); tool MCP
//! khai `.requires(…)`.

use autoxide_kernel::access::{Permission, ScopedPermission};

// Theo nút (bước 34): độ sâu `unit` / `subtree` = sản phẩm, bảng giá của nút / nhánh; `tenant` =
// của cả khách.
pub(crate) const PRODUCTS_READ: ScopedPermission = ScopedPermission::new(
    "catalog.products.read",
    "See the products, variants and categories in your scope, including drafts.",
);

pub(crate) const PRODUCTS_WRITE: ScopedPermission = ScopedPermission::new(
    "catalog.products.write",
    "Create and change the products and variants in your scope (not their sale status).",
);

pub(crate) const PRODUCTS_PUBLISH: ScopedPermission = ScopedPermission::new(
    "catalog.products.publish",
    "Change the sale status of the products in your scope: put on sale, stop, archive.",
);

pub(crate) const PRICES_READ: ScopedPermission =
    ScopedPermission::new("catalog.prices.read", "See the price lists and prices in your scope.");

pub(crate) const PRICES_WRITE: ScopedPermission = ScopedPermission::new(
    "catalog.prices.write",
    "Create price lists, add prices and set price floors in your scope.",
);

// `money`: người giữ nó là "người thứ hai" của lần đổi giá hàng loạt — duyệt cần phiên vừa xác nhận lại, và trao nó
// (role, lời mời) cũng vậy, để phiên cũ bị lấy cắp không tạo đồng phạm duyệt hộ (bước 54 P5).
pub(crate) const PRICES_APPROVE: ScopedPermission =
    ScopedPermission::new("catalog.prices.approve", "Approve bulk price changes in your scope.")
        .with_risk(autoxide_kernel::access::Risk::Money);

// Danh mục, thuộc tính và mã hàng có điều kiện thuộc cả khách: cần quyền ở độ sâu `tenant`.
pub(crate) const CATEGORIES_MANAGE: Permission = Permission::new(
    "catalog.categories.manage",
    "Manage the category tree, attributes and restricted-goods links of the whole tenant.",
);

pub(crate) const DOCUMENTS_MANAGE: ScopedPermission = ScopedPermission::new(
    "catalog.documents.manage",
    "Manage the licences and certificates of restricted products in your scope.",
);

pub(crate) const IMPORT: Permission =
    Permission::new("catalog.import", "Import products and prices from CSV files.");

pub(crate) const EXPORT: Permission =
    Permission::new("catalog.export", "Export products and prices to CSV files.");

pub(crate) const DOWNLOADS_MANAGE: Permission = Permission::new(
    "catalog.downloads.manage",
    "See and revoke the download grants of digital products.",
);

pub(crate) const COLLECTIONS_MANAGE: ScopedPermission = ScopedPermission::new(
    "catalog.collections.manage",
    "Create, change, order and archive the product collections in your scope for the website.",
);

// `money`: ngừng bán hay xoá biến thể đặt trước làm module orders tự huỷ phần chưa có hàng và hoàn tiền cho người mua
// đang chờ — cùng hạng với `orders.refund`: dùng và trao đều cần phiên vừa xác nhận lại.
pub(crate) const PREORDERS_STOP: ScopedPermission = ScopedPermission::new(
    "catalog.preorders.stop",
    "Stop or delete the pre-order variants in your scope; buyers still waiting are cancelled and refunded automatically.",
)
.with_risk(autoxide_kernel::access::Risk::Money);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        PRODUCTS_READ.permission(),
        PRODUCTS_WRITE.permission(),
        PRODUCTS_PUBLISH.permission(),
        PRICES_READ.permission(),
        PRICES_WRITE.permission(),
        PRICES_APPROVE.permission(),
        CATEGORIES_MANAGE,
        DOCUMENTS_MANAGE.permission(),
        IMPORT,
        EXPORT,
        DOWNLOADS_MANAGE,
        COLLECTIONS_MANAGE.permission(),
        PREORDERS_STOP.permission(),
    ]
}
