//! Mọi lý do `address` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant`. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Danh mục đơn vị hành chính là dữ liệu chung của cả nền tảng (bảng mặt điều khiển), không thuộc khách nào: event
/// nhập bộ dữ liệu ghi dưới khách nền tảng.
pub(crate) const PLATFORM_IMPORT_EVENT: CrossTenant = CrossTenant::new(
    "address.platform_import_event",
    "Record the import of a list of administrative units, which is platform-wide data, as an event of the \
     platform tenant.",
);

/// Mọi lý do của module (khai trong `Manifest::cross_tenant`).
pub(crate) const ALL: [CrossTenant; 1] = [PLATFORM_IMPORT_EVENT];
