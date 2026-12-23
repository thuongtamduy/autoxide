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

pub(crate) const FILE_ATTACHED: EventInfo = EventInfo::of::<FileAttached>(
    "A file was attached to a record of another module (`record`, `<module>.<kind>:<id>`).",
)
.about_tenant();
pub(crate) const FILE_DETACHED: EventInfo = EventInfo::of::<FileDetached>(
    "A file was detached from a record of another module (by a person, or because the record was removed).",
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
pub(crate) const FILE_PUBLISHED: EventInfo = EventInfo::of::<FilePublished>(
    "A file was made public: anyone may download it at its public address, without signing in.",
)
.about_tenant();
pub(crate) const FILE_UNPUBLISHED: EventInfo = EventInfo::of::<FileUnpublished>(
    "A file stopped being public; `reason` says why: by hand, or taken down with a record, which revokes its share links \
     too. Moving it to the trash or a virus found in it also ends it, recorded as those events.",
)
.about_tenant();
pub(crate) const FILE_HIDDEN: EventInfo = EventInfo::of::<FileHidden>(
    "A record (`record`) that holds a file was hidden, for example after a complaint; `withheld` says whether the file is \
     now closed to people who are not signed in (another record may still show it).",
)
.about_tenant();
pub(crate) const FILE_SHOWN: EventInfo = EventInfo::of::<FileShown>(
    "A record (`record`) that holds a file is shown again; the file is as public as before unless `withheld` is still \
     true, because another record keeps it hidden.",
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
    /// When the link stops working; absent: a permanent link (no end date).
    pub expires_at: Option<autoxide_kernel::time::Timestamp>,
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
    /// The user who uploaded the file; absent when their account was deleted and the file was kept because a
    /// record holds it.
    pub owner_id: Option<Uuid>,
}

/// Payload of `files.file_attached` and `files.file_detached`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AttachmentSnapshot {
    pub file_id: Uuid,
    /// The record, `<module>.<kind>:<id>`.
    #[schema(example = "orders.order:0190a5b2-0000-7000-8000-000000000001")]
    pub record: String,
}

/// Payload of `files.file_attached`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileAttached(pub AttachmentSnapshot);

impl Event for FileAttached {
    const NAME: &'static str = "files.file_attached";
}

/// Payload of `files.file_detached`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileDetached(pub AttachmentSnapshot);

impl Event for FileDetached {
    const NAME: &'static str = "files.file_detached";
}

/// Payload of `files.file_hidden` and `files.file_shown`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct HiddenSnapshot {
    pub file_id: Uuid,
    /// The record that was hidden or shown, `<module>.<kind>:<id>`.
    #[schema(example = "blog.article:0190a5b2-0000-7000-8000-000000000001")]
    pub record: String,
    /// Whether the file is withheld, after this change, from people who are not signed in.
    pub withheld: bool,
}

/// Payload of `files.file_hidden`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileHidden(pub HiddenSnapshot);

impl Event for FileHidden {
    const NAME: &'static str = "files.file_hidden";
}

/// Payload of `files.file_shown`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileShown(pub HiddenSnapshot);

impl Event for FileShown {
    const NAME: &'static str = "files.file_shown";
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

/// Payload of `files.file_published`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PublicationSnapshot {
    pub file_id: Uuid,
    pub file: FileSnapshot,
}

/// Payload of `files.file_published`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FilePublished(pub PublicationSnapshot);

impl Event for FilePublished {
    const NAME: &'static str = "files.file_published";
}

/// Why a file stopped being public.
#[derive(Debug, Clone, Copy, Serialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UnpublishReason {
    /// Someone who may see the file ended it.
    ByHand,
    /// The record `record` was deleted, or its module withdrew the file.
    Record,
    /// The account that the record holding the file was about was deleted.
    AccountDeleted,
}

/// Payload of `files.file_unpublished`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileUnpublished {
    pub file_id: Uuid,
    pub file: FileSnapshot,
    /// `by_hand`; `record`: the record holding it was deleted or withdrew it; `account_deleted`: the account that record
    /// was about was deleted.
    pub reason: UnpublishReason,
    /// The record, `<module>.<kind>:<id>`, when `reason` is `record`.
    pub record: Option<String>,
}

impl Event for FileUnpublished {
    const NAME: &'static str = "files.file_unpublished";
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
        FILE_ATTACHED,
        FILE_DETACHED,
        SHARE_LINK_CREATED,
        SHARE_LINK_REVOKED,
        SHARE_LINK_DOWNLOADED,
        FILE_PUBLISHED,
        FILE_UNPUBLISHED,
        FILE_HIDDEN,
        FILE_SHOWN,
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
            owner_id: Some(owner),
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
