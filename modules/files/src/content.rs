//! Tên file cho bộ quét nội dung (module ở repo riêng). Nội dung file không khai ở đây: ảnh được đọc cùng bản ghi mà nó gắn
//! vào (`ContentRecord::picture`), theo phần khai của module giữ bản ghi đó; file chưa gắn vào đâu là đồ riêng của người tải.

use autoxide_kernel::content::{ContentField, ContentKind, ContentRecord, ContentSource, Want};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use uuid::Uuid;

use crate::entity::{FileRow, NO_OWNER};
use crate::permissions::FILES_MANAGE;

const FILE: &str = "files.file";

pub(crate) const KINDS: &[ContentKind] =
    // `files.manage` là quyền thấy file của mọi người, tên không che.
    &[ContentKind::new(FILE, "file", "/api/v1/files/{id}", FILES_MANAGE)
            .owned()
            .personal_with(FILES_MANAGE)
            .changed_by(&[
                "files.file_uploaded",
                "files.file_updated",
                "files.file_deleted",
                "files.file_restored",
                "files.file_published",
                "files.file_unpublished",
                "files.file_hidden",
                "files.file_shown",
            ])
            .removed_by(&["files.file_purged"])];

pub(crate) const FIELDS: &[ContentField] = &[
    // Tên người ta đặt cho file của mình hay mang tên người, số hợp đồng: chỉ đọc trên máy chủ này.
    ContentField::personal(FILE, "name", &["StartUploadRequest.name", "UpdateFileRequest.name"]),
    // Mô tả và nhãn do cùng những người đó viết, có thể nhắc tới người trong ảnh.
    ContentField::personal(FILE, "alt_text", &["UpdateFileRequest.alt_text"]),
    ContentField::personal(FILE, "labels", &["ChangeLabelsRequest.add"]),
    ContentField::never(
        "The content of a file: a picture is read with the record that shows it, declared by the module of that record.",
        &["PUT /files/uploads/{id}/parts/{number}"],
    ),
    ContentField::never(
        "Labels to take off a file: they were read when they were put on.",
        &["ChangeLabelsRequest.remove"],
    ),
    ContentField::never(
        "A type, a checksum or a fixed choice: not text people write.",
        &[
            "RescanFilesRequest.scan_status",
            "StartUploadRequest.content_type",
            "StartUploadRequest.sha256",
        ],
    ),
];

pub(crate) struct FileContent;

#[autoxide_kernel::async_trait]
impl ContentSource for FileContent {
    async fn load(
        &self,
        tenant: &TenantContext,
        _kind: &str,
        ids: &[Uuid],
        _want: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        let read = tenant.db().read_latest();
        let files = read.find::<FileRow>().filter(FileRow::ID.is_in(ids.iter().copied()));
        // File không thuộc nút nào: của cả khách.
        let root = root_of(tenant.id()).as_uuid();
        let records = files.all().await?.into_iter().map(|file| {
            let public = file.published_at.is_some() && file.withheld_at.is_none();
            let mut record = ContentRecord::new(file.id, root, file.name.as_str(), public)
                .owned_by(Some(file.owner_id).filter(|owner| *owner != NO_OWNER));
            let labels = crate::labels::labels_of(&file).join(", ");
            record.text("name", None, file.name);
            if let Some(text) = file.alt_text {
                record.text("alt_text", None, text);
            }
            if !labels.is_empty() {
                record.text("labels", None, labels);
            }
            record
        });
        Ok(records.collect())
    }

    async fn ids_after(
        &self,
        tenant: &TenantContext,
        _kind: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let files = read.find::<FileRow>().filter(FileRow::ID.gt(after)).order_asc(FileRow::ID);
        let ids: Vec<(Uuid,)> = files.limit(limit).select((FileRow::ID,)).all().await?;
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}

#[cfg(test)]
#[path = "content_tests.rs"]
mod tests;
