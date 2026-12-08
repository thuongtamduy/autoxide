//! Mọi lý do `media` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong `Manifest::cross_tenant`
//! để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch dọn thùng rác (một job mỗi database) tìm khách có item quá hạn rồi xoá ở khách của từng item; module tắt thì
/// xoá nội dung qua kho file dùng chung.
pub(crate) const PURGE_TRASH: CrossTenant = CrossTenant::new(
    "media.purge_trash",
    "The trash schedule (one job per database) finds the tenants with media items in the trash past the trash period, \
     then deletes each item in the tenant it belongs to; while the module is turned off it deletes their files \
     through the shared file store.",
);

/// Dọn nội dung mồ côi: duyệt mọi kho file (khoá của mọi khách), mở khách ghi trong khoá để đối chiếu với item.
pub(crate) const CLEAN_ORPHANS: CrossTenant = CrossTenant::new(
    "media.clean_orphans",
    "The orphan clean-up lists the media files of every file store (shared and each placement's own), opens the \
     tenant named in each file key to check that no item points to the file, and deletes files no item points to.",
);

/// Lịch dọn lượt tải thẳng bỏ dở (một job mỗi database).
pub(crate) const PURGE_UPLOADS: CrossTenant = CrossTenant::new(
    "media.purge_uploads",
    "The direct upload schedule (one job per database) finds the abandoned direct uploads of every tenant, deletes \
     each one's file and row in the tenant it belongs to, and forgets completed uploads past their retention.",
);

/// Lệnh người vận hành làm lại ảnh thu nhỏ sau khi đổi cấu hình cỡ ảnh (cấu hình của cả máy chủ).
pub(crate) const REFRESH_VARIANTS: CrossTenant = CrossTenant::new(
    "media.refresh_variants",
    "The operator's `refresh_variants` command looks at the images of every tenant after the server's image sizes \
     changed and queues new smaller copies in each image's own tenant.",
);

/// Lệnh người vận hành gieo dữ liệu đo hiệu năng vào khách nêu theo tên.
pub(crate) const BENCH_SEED: CrossTenant = CrossTenant::new(
    "media.bench_seed",
    "The operator's benchmark seed command fills the tenant it names by short name with made-up images.",
);

/// Mọi lý do, cho `Manifest::cross_tenant`.
pub(crate) fn all() -> [CrossTenant; 5] {
    [PURGE_TRASH, CLEAN_ORPHANS, PURGE_UPLOADS, REFRESH_VARIANTS, BENCH_SEED]
}
