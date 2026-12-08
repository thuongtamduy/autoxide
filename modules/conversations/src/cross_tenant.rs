//! Mọi lý do `conversations` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở
//! đây; mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Hạn lưu tin nhắn là cấu hình của cả máy chủ: lịch dọn (một job mỗi database) xoá cuộc trò chuyện quá hạn của mọi
/// khách trên database đó, lúc module bật cũng như lúc tắt.
pub(crate) const PURGE_EXPIRED: CrossTenant = CrossTenant::new(
    "conversations.purge_expired",
    "The retention schedule (one job per database) deletes the conversations of every tenant whose last message is \
     older than the retention period, with their messages, read markers, reports, call-back requests and calls.",
);

/// Lịch dọn bản ghi âm (một job mỗi database) tìm khách có bản ghi quá hạn rồi xoá ở khách của từng bản ghi.
pub(crate) const PURGE_RECORDINGS: CrossTenant = CrossTenant::new(
    "conversations.purge_recordings",
    "The recording schedule (one job per database) finds the tenants with call recordings past their retention, \
     then deletes each recording in the tenant it belongs to; while the module is turned off it deletes the stored \
     copies through the shared file store.",
);

/// Lịch hết hạn yêu cầu gọi lại (một job mỗi database) tìm khách còn yêu cầu mở rồi xử lý ở khách của từng yêu cầu.
pub(crate) const EXPIRE_CALLBACKS: CrossTenant = CrossTenant::new(
    "conversations.expire_callbacks",
    "The call-back schedule (one job per database) finds the tenants with open call-back requests, then expires the \
     overdue ones in the tenant they belong to.",
);

/// Module tắt mà tài khoản bị xoá: bản sao bản ghi âm của người đó nằm trong kho file dùng chung.
pub(crate) const DELETED_ACCOUNT_RECORDINGS: CrossTenant = CrossTenant::new(
    "conversations.deleted_account_recordings",
    "While the module is turned off, the call recordings of a deleted account are erased from the shared file \
     store, under that account's tenant only.",
);

/// Mọi lý do, cho `Manifest::cross_tenant`.
pub(crate) fn all() -> [CrossTenant; 4] {
    [PURGE_EXPIRED, PURGE_RECORDINGS, EXPIRE_CALLBACKS, DELETED_ACCOUNT_RECORDINGS]
}
