//! Sửa thứ người ta đặt cho file: tên, và chữ thay ảnh (`alt_text`). Nội dung và loại không bao giờ đổi.
//!
//! `alt_text` là MỘT chuỗi, không phải một chuỗi mỗi ngôn ngữ: core không có dữ liệu nhiều ngôn ngữ (bản dịch chỉ dành cho câu
//! chữ của chính nó), và cùng một ảnh ở hai trang thường cần hai câu khác nhau. Trang nhiều ngôn ngữ giữ câu của từng ngôn ngữ ở
//! bản ghi hiện ảnh, dùng câu ở đây khi chưa có.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::search::word_key;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::FileRow;
use crate::events;
use crate::service::{FileRecord, FileService, check_name, details, visible};

/// Độ dài tối đa của chữ thay ảnh, theo ký tự.
pub(crate) const ALT_TEXT_MAX: usize = 1000;

/// Thứ người gọi muốn đổi; `None`: để nguyên.
#[derive(Debug, Default)]
pub(crate) struct FileChanges {
    pub name: Option<String>,
    /// `Some(None)`, hay chữ rỗng: xoá.
    pub alt_text: Option<Option<String>>,
}

impl FileChanges {
    /// Kiểm và làm sạch mọi ô; mọi lỗi báo một lần.
    fn checked(self) -> Result<Self, Error> {
        let mut problems: Vec<FieldError> = Vec::new();
        let name = self.name.and_then(|name| match check_name(&name) {
            Ok(name) => Some(name),
            Err(error) => {
                problems.extend(error.fields().iter().cloned());
                None
            }
        });
        let alt_text = self.alt_text.map(|text| {
            let text = text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty())?;
            if text.chars().count() > ALT_TEXT_MAX || text.chars().any(char::is_control) {
                problems.push(
                    FieldError::new(
                        "alt_text",
                        "invalid",
                        "must be at most {max} characters, without line breaks or control characters",
                    )
                    .with_param("max", ALT_TEXT_MAX),
                );
            }
            Some(text)
        });
        if problems.is_empty() {
            Ok(FileChanges { name, alt_text })
        } else {
            Err(Error::validation(problems))
        }
    }
}

impl FileService {
    /// Đổi tên và chữ thay ảnh của file `id` (tên làm sạch như lúc tải lên). `expected`: `updated_at` người gọi đã đọc
    /// (`If-Match`); lệch thì 412. Không gì đổi thì không ghi, không event. Ai xem được file (`visible`) thì sửa được.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: FileChanges,
        expected: Option<Timestamp>,
    ) -> Result<FileRecord, Error> {
        let changes = changes.checked()?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng: hai lần sửa không `If-Match` chạy đồng thời xếp hàng, nên `before` của event luôn là bản thật trước lần
        // sửa đó (Postgres read committed không tự bảo đảm).
        let before =
            transaction.find::<FileRow>().filter(FileRow::ID.eq(id)).for_update().one().await?;
        let before = visible(principal, before, id)?;
        // 412 kèm bản hiện tại (đã khoá, nên đúng là bản vừa đọc) để client tự gộp.
        let stale = |current: &FileRecord| {
            autoxide_kernel::version::changed_with(
                &crate::http::FileResponse::from(current.clone()),
                current.updated_at,
            )
        };
        if expected.is_some_and(|version| version != before.updated_at) {
            return Err(stale(&before));
        }
        let name = changes.name.unwrap_or_else(|| before.name.clone());
        let alt_text = changes.alt_text.unwrap_or_else(|| before.alt_text.clone());
        if (&name, &alt_text) == (&before.name, &before.alt_text) {
            return Ok(before);
        }
        let update = transaction
            .update::<FileRow>()
            .set(FileRow::SEARCH_TEXT, word_key(&name))
            .set(FileRow::NAME, name)
            .set(FileRow::ALT_TEXT, alt_text)
            .set(FileRow::UPDATED_AT, Timestamp::now())
            .filter(FileRow::ID.eq(id))
            .filter(FileRow::UPDATED_AT.eq(before.updated_at));
        let after = update.returning().await?.into_iter().next();
        let after = after.ok_or_else(|| stale(&before))?;
        let event = events::FileUpdated(Change::updated(details(&before), details(&after)));
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(file_id = %id, "file updated");
        Ok(after)
    }

    /// Chỉ đổi tên.
    pub(crate) async fn rename(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        name: &str,
        expected: Option<Timestamp>,
    ) -> Result<FileRecord, Error> {
        let changes = FileChanges { name: Some(name.to_owned()), alt_text: None };
        self.update(tenant, principal, id, changes, expected).await
    }
}

#[cfg(test)]
#[path = "edit_tests.rs"]
pub(crate) mod tests;
