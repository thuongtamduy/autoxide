//! Mọi lý do `forms` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong `Manifest::cross_tenant`
//! để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch dọn theo hạn (một job mỗi database, cả khi module tắt): quét bảng của mọi khách trên database, mở khách của
/// từng dòng để xoá bài quá hạn và bản xuất CSV ở đúng khách đó; khi module tắt, mở kho file chung để xoá file xuất.
pub(crate) const CLEANUP: CrossTenant = CrossTenant::new(
    "forms.cleanup",
    "The retention schedule (one job per database, also while the module is turned off) sweeps the form tables of \
     every tenant: it finds the tenants that have forms or exports, deletes each tenant's expired submissions and \
     CSV exports in that tenant (through the shared file store when the module is turned off), and clears old \
     network-address hashes, orphan submissions, nonces and counters.",
);

/// Mọi lý do của module, khai trong `Manifest::cross_tenant`.
pub(crate) const ALL: [CrossTenant; 1] = [CLEANUP];
