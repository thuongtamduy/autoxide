//! Tìm kiếm chung mẫu: ghi chú có tiêu đề chứa chữ tìm, đúng những ghi chú ô `q` của danh sách trả cho cùng người gọi.
//! Một struct cho mỗi loại bản ghi, đăng ký ở `start`.

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::search::fold;
use autoxide_kernel::tenancy::CallerScope;

use crate::permissions::{NOTE_SHARES, NOTES_READ};
use crate::service::Note;

pub(crate) struct NoteFinder;

#[autoxide_kernel::async_trait]
impl FinderSource for NoteFinder {
    fn kind(&self) -> &'static str {
        "notes.note"
    }

    fn permission(&self) -> Permission {
        NOTES_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let principal = scope.principal();
        // Chữ tìm chỉ có dấu ghép thì rỗng sau `fold`; chuỗi rỗng khớp mọi dòng nên không tìm.
        let text = fold(&query.text);
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        // Kernel chỉ kiểm người gọi có `notes.read` Ở ĐÂU ĐÓ; dòng nào họ thấy là việc của nguồn. Hai điều kiện: phạm vi
        // cộng ghi chú được chia (như danh sách), và các đơn vị đang hỏi. Module không có chia sẻ thì một lời gọi là đủ:
        // `scope.filter(Note::ORG_ID, Some(Note::OWNER_ID))?`.
        let allowed = principal.scope_on(
            scope.tenant(),
            &NOTES_READ,
            &NOTE_SHARES,
            Note::ID,
            Note::ORG_ID,
            Some(Note::OWNER_ID),
        )?;
        let read = scope.tenant().db().read();
        let mut notes = read
            .find::<Note>()
            .filter(allowed)
            .filter(scope.within(Note::ORG_ID))
            .filter(Note::TITLE_FOLDED.contains_verbatim(&text));
        // Tìm trúng là lộ tiêu đề: người thiếu `notes.read_personal` mà với tới ghi chú người khác chỉ tìm ghi chú của
        // mình, như `q` của danh sách. Nhờ vậy kết quả không bao giờ cần che. Có quyền mà phải xác nhận lại phiên thì
        // coi như chưa có (`unwrap_or`): ô tìm chung không có chỗ để hỏi, và ghi chú của mình vẫn tìm được.
        if crate::personal::title_search_only_own(principal).unwrap_or(true) {
            notes = notes.filter(Note::OWNER_ID.eq(principal.user_id()));
        }
        let page = PageRequest::first(u32::from(query.limit), Order::Desc);
        let found = notes.page(Note::ID, &page).await?;
        Ok(found.data.into_iter().map(|note| Found::new(note.id, note.title)).collect())
    }
}
