//! Bản ghi (lớp `db` của kernel) của module `conversations`. Chỉ dùng trong module này.

pub(crate) mod block;
pub(crate) mod call;
pub(crate) mod callback;
pub(crate) mod message;
pub(crate) mod read;
pub(crate) mod report;
pub(crate) mod thread;
pub(crate) mod voice_event;
pub(crate) mod voice_line;

/// Mọi bản ghi của module, khai cho kernel kiểm với schema thật lúc khởi động.
pub(crate) fn records() -> Vec<autoxide_kernel::db::RecordInfo> {
    use autoxide_kernel::db::RecordInfo;
    vec![
        RecordInfo::of::<block::Model>(),
        RecordInfo::of::<call::Model>(),
        RecordInfo::of::<callback::Model>(),
        RecordInfo::of::<message::Model>(),
        RecordInfo::of::<read::Model>(),
        RecordInfo::of::<report::Model>(),
        RecordInfo::of::<thread::Model>(),
        RecordInfo::of::<voice_event::Model>(),
        RecordInfo::of::<voice_line::Model>(),
    ]
}
