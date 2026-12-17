//! Mọi lý do `notifications` chạm dữ liệu của khách khác khách nó được trao, khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở
//! đây; mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Job dọn theo hạn lưu (một job mỗi database, cả khi module tắt): hạn lưu là của cả bản cài.
pub(crate) const PURGE: CrossTenant = CrossTenant::new(
    "notifications.purge",
    "The retention schedule (one job per database, also while the module is turned off) blanks the addresses of \
     old sent messages and deletes the expired inbox rows of every tenant on that database.",
);

/// Thông báo của nền tảng: ghi ở khách nền tảng rồi gửi tới quản trị viên của mọi khách đang hoạt động.
pub(crate) const PLATFORM_NOTICE: CrossTenant = CrossTenant::new(
    "notifications.platform_notice",
    "A notice of the platform operator is queued in the platform tenant, then sent to the administrators of every \
     active tenant, page by page.",
);

/// `Notifier::notify` của `api` nhận ID khách: thường là khách người gọi đang
/// làm, nhưng một module chạy ở ngữ cảnh nền tảng có thể báo quản trị viên của một khách khác.
pub(crate) const NOTIFIER: CrossTenant = CrossTenant::new(
    "notifications.notifier",
    "Other modules call `Notifier::notify` with the ID of the tenant to notify: usually the tenant they work in, \
     and for a module working from the platform, the tenant whose administrators get a notice. The notification is \
     written in the tenant of that ID.",
);

/// Link huỷ nhận một chạm trong email (`crate::unsubscribe`): hộp thư gọi nó trên tên miền chính, không header khách;
/// khách lấy từ token đã ký bằng khoá riêng của khách đó.
pub(crate) const UNSUBSCRIBE: CrossTenant = CrossTenant::new(
    "notifications.unsubscribe",
    "A one-click unsubscribe link in a notification email turns that kind of email off for its recipient in the \
     tenant named in the link's token, which is signed with that tenant's own key.",
);

/// Mọi lý do của module, cho `Manifest::cross_tenant`.
pub(crate) const ALL: [CrossTenant; 4] = [PURGE, PLATFORM_NOTICE, NOTIFIER, UNSUBSCRIBE];
