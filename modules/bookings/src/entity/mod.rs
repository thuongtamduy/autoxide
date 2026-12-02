//! Bản ghi (lớp `db` của kernel) của module `bookings`: mỗi bảng một file.

pub(crate) mod booking;
pub(crate) mod exception;
pub(crate) mod guest_challenge;
pub(crate) mod resource;
pub(crate) mod schedule;
pub(crate) mod service;
pub(crate) mod service_resource;
pub(crate) mod session;
pub(crate) mod slot;

/// Mọi bản ghi của module, khai cho kernel kiểm với schema thật lúc khởi động.
pub(crate) fn records() -> Vec<autoxide_kernel::db::RecordInfo> {
    use autoxide_kernel::db::RecordInfo;
    vec![
        RecordInfo::of::<booking::Model>(),
        RecordInfo::of::<exception::Model>(),
        RecordInfo::of::<guest_challenge::Model>(),
        RecordInfo::of::<resource::Model>(),
        RecordInfo::of::<schedule::Model>(),
        RecordInfo::of::<service::Model>(),
        RecordInfo::of::<service_resource::Model>(),
        RecordInfo::of::<session::Model>(),
        RecordInfo::of::<slot::Model>(),
    ]
}
