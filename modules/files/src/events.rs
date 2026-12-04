//! Event module `files` phát, cùng hình dạng `{"before": …, "after": …}` với các module
//! khác để audit log ghi "trước / sau".

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

pub(crate) const FILE_UPLOADED: EventInfo =
    EventInfo::of::<FileUploaded>("A file was uploaded; `after` holds its details.").about_tenant();
pub(crate) const FILE_DELETED: EventInfo =
    EventInfo::of::<FileDeleted>("A file was deleted; `before` holds its details.").about_tenant();

/// A stored file, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileSnapshot {
    /// The file name given at upload.
    pub name: String,
    pub content_type: String,
    /// Size in bytes.
    pub size: i64,
    /// SHA-256 of the content, hex.
    pub sha256: String,
    /// The user who owns the file.
    pub owner_id: Uuid,
}

/// Payload of `files.file_uploaded`: `after` is the new file.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileUploaded(pub Change<FileSnapshot>);

impl Event for FileUploaded {
    const NAME: &'static str = "files.file_uploaded";
}

/// Payload of `files.file_deleted`: `before` is the deleted file.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileDeleted(pub Change<FileSnapshot>);

impl Event for FileDeleted {
    const NAME: &'static str = "files.file_deleted";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![FILE_UPLOADED, FILE_DELETED]
}

/// Chủ thể (subject) của event về file `id`.
pub(crate) fn file_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("files.file:{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // JSON trên dây giữ đúng như khi payload còn dựng bằng `json!`.
    #[test]
    fn json_tren_day_khong_doi() {
        let owner = Uuid::now_v7();
        let file = || FileSnapshot {
            name: "a.pdf".into(),
            content_type: "application/pdf".into(),
            size: 12,
            sha256: "ab".into(),
            owner_id: owner,
        };
        let old = json!({
            "name": "a.pdf", "content_type": "application/pdf", "size": 12, "sha256": "ab", "owner_id": owner,
        });
        assert_eq!(
            serde_json::to_value(FileUploaded(Change::created(file()))).unwrap(),
            json!({"after": old})
        );
        assert_eq!(
            serde_json::to_value(FileDeleted(Change::deleted(file()))).unwrap(),
            json!({"before": old})
        );
    }
}
