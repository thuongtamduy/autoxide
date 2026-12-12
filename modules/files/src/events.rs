//! Event module `files` phát, cùng hình dạng `{"before": …, "after": …}` với các module
//! khác để audit log ghi "trước / sau".

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

pub(crate) const FILE_UPLOADED: EventInfo =
    EventInfo::of::<FileUploaded>("A file was uploaded; `after` holds its details.").about_tenant();
pub(crate) const FILE_UPDATED: EventInfo =
    EventInfo::of::<FileUpdated>("A file was renamed; `before` and `after` hold its details.")
        .about_tenant();
pub(crate) const FILE_DELETED: EventInfo =
    EventInfo::of::<FileDeleted>("A file was moved to the trash; `before` holds its details.")
        .about_tenant();
pub(crate) const FILE_RESTORED: EventInfo =
    EventInfo::of::<FileRestored>("A file was restored from the trash; `after` holds its details.")
        .about_tenant();
pub(crate) const FILE_PURGED: EventInfo = EventInfo::of::<FilePurged>(
    "A file in the trash was deleted for good, with its content; `before` holds its details.",
)
.about_tenant();
pub(crate) const FILE_INFECTED: EventInfo = EventInfo::of::<FileInfected>(
    "The virus scanner found a threat in a file; the file is quarantined (nobody can download it) until \
     someone with `files.manage` deletes it.",
)
.about_tenant();

pub(crate) const SHARE_LINK_CREATED: EventInfo = EventInfo::of::<ShareLinkCreated>(
    "A public share link of a file was created (the link itself is never in the event).",
)
.about_tenant();
pub(crate) const SHARE_LINK_REVOKED: EventInfo =
    EventInfo::of::<ShareLinkRevoked>("A public share link of a file was revoked.").about_tenant();
pub(crate) const SHARE_LINK_DOWNLOADED: EventInfo = EventInfo::of::<ShareLinkDownloaded>(
    "Someone downloaded a file through a public share link; `downloads` counts this one.",
)
.about_tenant();

/// A public share link, as events tell it (never its token).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ShareLinkSnapshot {
    pub link_id: Uuid,
    /// The shared file.
    pub file_id: Uuid,
    /// The user who created the link.
    pub created_by: Uuid,
    pub expires_at: autoxide_kernel::time::Timestamp,
    /// Most downloads the link allows; absent: no limit.
    pub max_downloads: Option<i64>,
    /// Downloads served so far.
    pub downloads: i64,
}

/// Payload of `files.share_link_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ShareLinkCreated(pub ShareLinkSnapshot);

impl Event for ShareLinkCreated {
    const NAME: &'static str = "files.share_link_created";
}

/// Payload of `files.share_link_revoked`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ShareLinkRevoked(pub ShareLinkSnapshot);

impl Event for ShareLinkRevoked {
    const NAME: &'static str = "files.share_link_revoked";
}

/// Payload of `files.share_link_downloaded`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ShareLinkDownloaded(pub ShareLinkSnapshot);

impl Event for ShareLinkDownloaded {
    const NAME: &'static str = "files.share_link_downloaded";
}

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

/// Payload of `files.file_updated`: `before` and `after` are the file around the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileUpdated(pub Change<FileSnapshot>);

impl Event for FileUpdated {
    const NAME: &'static str = "files.file_updated";
}

/// Payload of `files.file_deleted`: `before` is the file moved to the trash.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileDeleted(pub Change<FileSnapshot>);

impl Event for FileDeleted {
    const NAME: &'static str = "files.file_deleted";
}

/// Payload of `files.file_restored`: `after` is the restored file.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileRestored(pub Change<FileSnapshot>);

impl Event for FileRestored {
    const NAME: &'static str = "files.file_restored";
}

/// Payload of `files.file_purged`: `before` is the file deleted for good.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FilePurged(pub Change<FileSnapshot>);

impl Event for FilePurged {
    const NAME: &'static str = "files.file_purged";
}

/// Payload of `files.file_infected`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileInfected {
    /// Id of the quarantined file.
    pub file_id: Uuid,
    pub file: FileSnapshot,
    /// What the scanner found, as it names it (e.g. `Eicar-Test-Signature`).
    pub threat: String,
}

impl Event for FileInfected {
    const NAME: &'static str = "files.file_infected";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        FILE_UPLOADED,
        FILE_UPDATED,
        FILE_DELETED,
        FILE_RESTORED,
        FILE_PURGED,
        FILE_INFECTED,
        SHARE_LINK_CREATED,
        SHARE_LINK_REVOKED,
        SHARE_LINK_DOWNLOADED,
    ]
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
