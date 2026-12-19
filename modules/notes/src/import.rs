//! Nhập ghi chú hàng loạt từ CSV / Excel: mẫu cho module khác khai một importer.
//!
//! - Khai tĩnh trong `Manifest::importers` ([`NOTES_IMPORT`]): tên `notes.notes`, cột và kiểu, permission cần có.
//! - Cài `ImportHandler` ([`NotesImport`]) và đăng ký ở `start` (`StartContext::import_handler`): kiểm một dòng bằng
//!   chính các hàm kiểm của service, giữ chỗ hạn mức cho cả lô TRƯỚC transaction, ghi lô trong transaction kernel mở
//!   bằng `NoteService::insert_in` — cùng hàm REST dùng, nên nhập không làm được gì REST không làm được.
//!
//! Kernel lo phần còn lại: lượt nhập, đọc file theo dòng, kiểm kiểu cột, ghi theo lô, chạy lại không trùng, huỷ, lỗi
//! từng dòng, audit (`/api/v1/kernel/imports`).

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
// Nâng cao, hạng thử nghiệm (feature `unstable`): nhập hàng loạt từ CSV / Excel (docs/MODULE_GUIDE.md, "Experimental parts of the sample").
use autoxide_kernel::unstable::imports::{
    ColumnKind, ImportBatch, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};

use crate::permissions::NOTES_WRITE;
use uuid::Uuid;

use crate::service::{
    NOTES_LIMIT, NewNote, Note, NoteService, PreparedNote, at, prepare, title_taken,
};

/// Cột của file nhập ghi chú. Độ dài khai ở đây để kernel báo sớm; service vẫn kiểm lại như REST.
const COLUMNS: [ImportColumn; 3] = [
    ImportColumn::text("title", "Title of the note, unique among your notes.")
        .required()
        .max_length(200),
    ImportColumn::text("body", "Text of the note.").max_length(crate::config::BODY_CEILING as u32),
    ImportColumn::new(
        "org_id",
        ColumnKind::Uuid,
        "Organization unit of the note; left empty: your only unit (the root with tenant-wide access).",
    ),
];

/// Importer `notes.notes`: một ghi chú mỗi dòng, cần `notes.write` (xét ở nút của từng dòng).
pub(crate) const NOTES_IMPORT: Importer = Importer::new(
    "notes.notes",
    "Notes, one per row: a title, a body, and optionally the organization unit (`org_id`).",
    NOTES_WRITE.permission(),
    &COLUMNS,
);

/// Phần của `notes` cho importer `notes.notes`.
pub(crate) struct NotesImport(pub(crate) Arc<NoteService>);

#[autoxide_kernel::async_trait]
impl ImportHandler for NotesImport {
    type Row = PreparedNote;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<PreparedNote, Error> {
        let input = NewNote {
            title: row.text("title").unwrap_or_default().to_owned(),
            body: row.text("body").unwrap_or_default().to_owned(),
            org_id: row.uuid("org_id"),
        };
        // Kiểm sớm bằng chính hàm kiểm của service (độ dài, nút mặc định), rồi quyền ghi ở nút và tên chưa trùng — không
        // khoá: lúc ghi, `insert_in` kiểm lại quyền trong transaction và index unique chặn tên trùng (cả trùng trong file).
        let (tenant, principal) = (context.tenant(), context.principal());
        let prepared = prepare(self.0.body_max(), tenant, principal, input, Uuid::now_v7()).await?;
        principal
            .require_write_at_unlocked(
                &tenant.db().read(),
                &NOTES_WRITE,
                at(prepared.org, prepared.owner),
            )
            .await?;
        // `read_latest`: dòng bị từ chối vì tên đã có là một quyết định ghi — không đọc bản sao trễ.
        let taken = tenant
            .db()
            .read_latest()
            .find::<Note>()
            .filter(Note::OWNER_ID.eq(prepared.owner))
            .filter(Note::TITLE.eq(prepared.title.clone()))
            .exists()
            .await?;
        if taken {
            return Err(title_taken(&prepared.title));
        }
        Ok(prepared)
    }

    // Hạn mức số ghi chú: giữ chỗ cả lô một lần, TRƯỚC transaction ghi (SQLite chỉ một bên ghi), theo tên lô ổn định
    // để lượt chạy lại sau sự cố không giữ thêm.
    async fn before_write(
        &self,
        context: &ImportContext,
        batch: &ImportBatch,
        rows: &[PreparedNote],
    ) -> Result<(), Error> {
        let amount = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        self.0
            .entitlements()
            .reserve(context.tenant().id(), &NOTES_LIMIT, amount, batch.reference())
            .await
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<PreparedNote>,
    ) -> Result<(), Error> {
        for note in rows {
            self.0.insert_in(transaction, context.tenant(), context.principal(), note).await?;
        }
        Ok(())
    }

    async fn after_write(
        &self,
        context: &ImportContext,
        batch: &ImportBatch,
        committed: bool,
    ) -> Result<(), Error> {
        let entitlements = self.0.entitlements();
        let tenant = context.tenant().id();
        if committed {
            entitlements.confirm(tenant, &NOTES_LIMIT, batch.reference()).await
        } else {
            entitlements.release(tenant, &NOTES_LIMIT, batch.reference()).await
        }
    }
}
