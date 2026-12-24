//! Số liệu tổng quan mẫu: số ghi chú người gọi thấy trong danh sách. Một struct cho mỗi con số, đăng ký ở `start`.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::tenancy::CallerScope;

use crate::permissions::{NOTE_SHARES, NOTES_READ};
use crate::service::Note;

pub(crate) struct NoteCount;

#[autoxide_kernel::async_trait]
impl FigureSource for NoteCount {
    fn figure(&self) -> Figure {
        // Nhãn dịch ở `locales/vi.json` bằng khoá `text:Notes`.
        Figure::count("notes.notes", "Notes", NOTES_READ.permission())
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        // Module thật nên chọn con số nhỏ tự nhiên (việc đang chờ, có index theo trạng thái): đếm cả bảng thì thời gian tăng
        // theo số dòng, mà trang tổng quan đọc lại mỗi lần mở.
        // Đúng những dòng `GET /api/v1/notes` trả: phạm vi của người gọi cộng ghi chú được chia, trong các đơn vị đang
        // hỏi. Module không có chia sẻ thì một lời gọi là đủ: `scope.filter(Note::ORG_ID, Some(Note::OWNER_ID))?`.
        let allowed = scope.principal().scope_on(
            scope.tenant(),
            &NOTES_READ,
            &NOTE_SHARES,
            Note::ID,
            Note::ORG_ID,
            Some(Note::OWNER_ID),
        )?;
        let read = scope.tenant().db().read();
        let notes = read.find::<Note>().filter(allowed).filter(scope.within(Note::ORG_ID));
        Ok(FigureValue::Count(notes.count().await?))
    }
}
