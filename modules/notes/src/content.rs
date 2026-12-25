//! Nội dung ghi chú cho bộ quét (module ở repo riêng): trường nào được đọc, và nạp chúng (docs/guides/content-scanning.md).
//!
//! Ghi chú là chữ riêng của một người, chưa ai khác thấy nếu chủ không chia sẻ: khai `personal`, nên chỉ được đọc trên
//! chính máy chủ này, không bao giờ gửi cho dịch vụ bên ngoài. Module có nội dung đăng công khai (bài viết, sản phẩm) thì
//! khai `ContentField::outside`.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::content::{
    ContentField, ContentKind, ContentRecord, ContentSource, Want,
};
use uuid::Uuid;

use crate::entity::Note;
use crate::permissions::{NOTES_READ, NOTES_READ_PERSONAL};

const NOTE: &str = "notes.note";

pub(crate) const KINDS: &[ContentKind] =
    &[ContentKind::new(NOTE, "note", "/api/v1/notes/{id}", NOTES_READ.permission())
        .owned()
        .personal_with(NOTES_READ_PERSONAL)
        // Vào thùng rác thì `load` không trả ghi chú nữa; lấy ra thì trả lại.
        .changed_by(&[
            "notes.note_created",
            "notes.note_updated",
            "notes.note_deleted",
            "notes.note_restored",
        ])
        .removed_by(&["notes.note_purged"])];

pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::personal(NOTE, "title", &["CreateNoteRequest.title", "UpdateNoteRequest.title"]),
    ContentField::personal(NOTE, "body", &["CreateNoteRequest.body", "UpdateNoteRequest.body"]),
];

pub(crate) struct NoteContent;

#[autoxide_kernel::async_trait]
impl ContentSource for NoteContent {
    async fn load(
        &self,
        tenant: &TenantContext,
        _kind: &str,
        ids: &[Uuid],
        _want: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        let read = tenant.db().read_latest();
        let notes = read.find::<Note>().filter(Note::ID.is_in(ids.iter().copied())).all().await?;
        let records = notes.into_iter().map(|note| {
            let mut record = ContentRecord::new(note.id, note.org_id, note.title.as_str(), false)
                .owned_by(Some(note.owner_id));
            record.text("title", None, note.title);
            record.text("body", None, note.body);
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
        let notes = read.find::<Note>().filter(Note::ID.gt(after)).order_asc(Note::ID).limit(limit);
        let ids: Vec<(Uuid,)> = notes.select((Note::ID,)).all().await?;
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}
