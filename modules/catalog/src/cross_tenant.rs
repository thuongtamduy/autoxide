//! Mọi lý do `catalog` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở
//! đây; mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Job bỏ dòng bán cũ (một job mỗi database): tìm khách có dòng quá cửa sổ rồi xoá và tính lại ở khách đó.
pub(crate) const REFRESH_SALES: CrossTenant = CrossTenant::new(
    "catalog.refresh_sales",
    "The sales window schedule (one job per database) finds the tenants on that database with sold-product rows \
     older than the window, then deletes them and recomputes the figures of those products in each tenant.",
);

/// Job dừng hàng của người bán chưa định danh (một job mỗi database).
pub(crate) const SELLER_KYC_SWEEP: CrossTenant = CrossTenant::new(
    "catalog.seller_kyc_sweep",
    "The seller identity schedule (one job per database) finds the tenants on that database selling goods of a \
     unit other than their root, then pauses, in each marketplace tenant, the goods of sellers whose identity is \
     not verified.",
);

/// Job xoá file nhập / xuất quá hạn (một job mỗi database).
pub(crate) const TRANSFER_CLEANUP: CrossTenant = CrossTenant::new(
    "catalog.transfer_cleanup",
    "The import and export retention schedule (one job per database) finds the transfer files of every tenant on \
     that database past their retention, then deletes each file and clears its row in the tenant it belongs to.",
);

/// Job giá theo lịch (một job mỗi database).
pub(crate) const SCHEDULED_PRICES: CrossTenant = CrossTenant::new(
    "catalog.scheduled_prices",
    "The scheduled price check (one job per database, every minute) finds the tenants on that database with \
     prices that just started or ended, then rebuilds the storefront data of those products in each tenant.",
);

/// Job tính lại mức sẵn sàng theo ngày (một job mỗi database).
pub(crate) const REFRESH_READINESS: CrossTenant = CrossTenant::new(
    "catalog.refresh_readiness",
    "The daily readiness schedule (one job per database) finds the products with documents and the categories \
     whose restriction rules or required attributes change on a date, in every tenant on that database, then \
     recomputes the readiness of those products in each tenant.",
);

/// Nạp gói quy tắc (dữ liệu dùng chung mọi khách) xếp job tính lại trên mọi database.
pub(crate) const RULES_PACK_REFRESH: CrossTenant = CrossTenant::new(
    "catalog.rules_pack_refresh",
    "Loading a restricted-goods rules pack (shared by every tenant) queues a readiness refresh on every database \
     of the installation.",
);

/// Lệnh vận hành `catalog.rebuild_storefront` nêu khách bằng tên ngắn (không nêu: khách nền tảng).
pub(crate) const REBUILD_STOREFRONT_TASK: CrossTenant = CrossTenant::new(
    "catalog.rebuild_storefront_task",
    "The operator command that rebuilds the storefront data opens the tenant it names by short name, or the \
     platform tenant when it names none.",
);

/// Lệnh vận hành nạp gói quy tắc tạo thuộc tính nhãn hàng ở khách nêu bằng tên ngắn (không nêu: khách nền tảng).
pub(crate) const LOAD_RULES_TASK: CrossTenant = CrossTenant::new(
    "catalog.load_rules_task",
    "The operator command that loads a rules pack creates the label attributes of the pack in the tenant it names \
     by short name, or in the platform tenant when it names none.",
);

/// Mọi lý do của module, cho `Manifest::cross_tenant`.
pub(crate) const ALL: [CrossTenant; 8] = [
    REFRESH_SALES,
    SELLER_KYC_SWEEP,
    TRANSFER_CLEANUP,
    SCHEDULED_PRICES,
    REFRESH_READINESS,
    RULES_PACK_REFRESH,
    REBUILD_STOREFRONT_TASK,
    LOAD_RULES_TASK,
];
