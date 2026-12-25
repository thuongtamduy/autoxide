//! Xuất ghi chú ra CSV: mẫu cho module khác khai một exporter.
//!
//! - Khai tĩnh trong `Manifest::exporters` ([`NOTES_EXPORT`]): tên `notes.notes`, cột và kiểu, permission cần có. Cột
//!   cùng tên với importer `notes.notes` (`import.rs`) nên file xuất ra nhập lại được.
//! - Khai bộ lọc ([`FILTERS`]): kernel kiểm giá trị người xuất gửi rồi trao qua `ExportContext::filters`. Bộ lọc chỉ làm hẹp:
//!   đưa nó vào chính hàm danh sách, nơi phạm vi của người xuất vẫn được áp.
//! - Cài `ExportHandler` ([`NotesExport`]) và đăng ký ở `start` (`StartContext::export_handler`): trả từng trang bằng
//!   chính `NoteService::list` mà REST dùng, với người xuất — cùng phạm vi, cùng cách che, nên file không chứa gì danh
//!   sách không cho xem.
//!
//! Kernel lo phần còn lại: chạy nền, kiểm lại người xuất trước mỗi trang, file, tải về, hạn xoá, chặn công thức, audit
//! (`/api/v1/kernel/exports`).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::ColumnKind;
use autoxide_kernel::pagination::{Page, PageRequest};

use crate::listing::{NoteListing, SEARCH_MAX_LENGTH};
use crate::permissions::NOTES_READ;
use crate::service::NoteService;

const COLUMNS: [ExportColumn; 4] = [
    ExportColumn::text("title", "Title of the note."),
    ExportColumn::text("body", "Text of the note."),
    ExportColumn::new("org_id", ColumnKind::Uuid, "Organization unit of the note."),
    ExportColumn::new("created_at", ColumnKind::Timestamp, "When the note was created."),
];

const FILTERS: [ExportFilter; 1] = [ExportFilter::text(
    "q",
    "Only notes whose title contains this text, whatever the case and accents.",
)
.max_length(SEARCH_MAX_LENGTH as u32)];

/// Exporter `notes.notes`: mọi ghi chú người xuất được xem, mỗi dòng một ghi chú.
pub(crate) const NOTES_EXPORT: Exporter = Exporter::new(
    "notes.notes",
    "The notes you may read, one per row, oldest first.",
    NOTES_READ.permission(),
    &COLUMNS,
)
.filters(&FILTERS);

/// Phần của `notes` cho exporter `notes.notes`.
pub(crate) struct NotesExport(pub(crate) Arc<NoteService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for NotesExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let listing = NoteListing::search(context.filters().text("q")?);
        let notes = self.0.list(context.tenant(), context.principal(), &listing, page).await?;
        Ok(notes.map(|note| {
            ExportRow::new()
                .with("title", note.title)
                .with("body", note.body)
                .with("org_id", note.org_id)
                .with("created_at", note.created_at)
        }))
    }
}
