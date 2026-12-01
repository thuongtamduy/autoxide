//! Bảng (lớp `db` của kernel, D-20261126-kernel-data-layer) của module `support`. Chỉ dùng trong module này.

pub(crate) mod auto_reply;
pub(crate) mod draft;
pub(crate) mod link;
pub(crate) mod message;
pub(crate) mod policy;
pub(crate) mod routing_rule;
pub(crate) mod saved_reply;
pub(crate) mod team;
pub(crate) mod team_member;
pub(crate) mod ticket;

/// Mọi bản ghi của module, khai cho kernel kiểm với schema thật lúc khởi động.
pub(crate) fn records() -> Vec<autoxide_kernel::db::RecordInfo> {
    use autoxide_kernel::db::RecordInfo;
    vec![
        RecordInfo::of::<auto_reply::Model>(),
        RecordInfo::of::<draft::Model>(),
        RecordInfo::of::<link::Model>(),
        RecordInfo::of::<message::Model>(),
        RecordInfo::of::<policy::Model>(),
        RecordInfo::of::<routing_rule::Model>(),
        RecordInfo::of::<saved_reply::Model>(),
        RecordInfo::of::<team::Model>(),
        RecordInfo::of::<team_member::Model>(),
        RecordInfo::of::<ticket::Model>(),
    ]
}
