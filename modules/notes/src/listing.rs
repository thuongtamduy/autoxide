//! Danh sách ghi chú: chọn cột sắp (`sort`) và tìm theo tiêu đề (`q`). REST và tool MCP dùng chung kiểu này, nên
//! cùng tham số, cùng kiểm tra, cùng lỗi. Đây là chỗ DUY NHẤT trong repo dùng `SortChoicePageQuery` làm mẫu.
//!
//! Mỗi cách sắp cần một index khớp `tenant_id [AND owner_id] AND deleted_at IS NULL ORDER BY <cột>, id`
//! (`migration/m0001_create_note.rs`), nếu không database đọc cả phạm vi rồi sắp: thời gian tăng theo cỡ bảng.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Order, Page, PageRequest, SortChoicePageQuery};
use autoxide_kernel::tenancy::TenantContext;
// Nâng cao, hạng thử nghiệm (feature `unstable`): tìm theo tiêu đề bỏ dấu (docs/MODULE_GUIDE.md, "Experimental parts of the sample").
use autoxide_kernel::search::fold;
use serde::Deserialize;

use crate::permissions::{NOTE_SHARES, NOTES_READ};
use crate::service::{Note, NoteService};

/// Độ dài tối đa của `q`: bằng tiêu đề (không tiêu đề nào dài hơn).
pub(crate) const SEARCH_MAX_LENGTH: usize = 200;

/// Column to sort the list by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NoteSort {
    /// When the note was created (the default). Newest first unless `order=asc`.
    #[default]
    Created,
    /// When the note was last changed. Most recently changed first unless `order=asc`.
    Updated,
    /// Title, A to Z unless `order=desc`.
    Title,
}

impl NoteSort {
    /// Tên như client gõ (`created`, `updated`, `title`), cho tool MCP: schema đầu vào của tool không được lồng kiểu
    /// khác, nên `sort` ở đó là chuỗi thường. Tên lạ → lỗi 422 trên trường `sort`, như REST.
    pub(crate) fn from_name(name: &str) -> Result<Self, Error> {
        match name {
            "created" => Ok(NoteSort::Created),
            "updated" => Ok(NoteSort::Updated),
            "title" => Ok(NoteSort::Title),
            _ => Err(Error::validation(vec![FieldError::new(
                "sort",
                "one_of",
                "must be one of: created, updated, title",
            )])),
        }
    }

    /// Thứ tự khi client không gửi `order`: thời gian thì mới trước, tiêu đề thì A→Z.
    fn default_order(self) -> Order {
        match self {
            NoteSort::Created | NoteSort::Updated => Order::Desc,
            NoteSort::Title => Order::Asc,
        }
    }
}

/// Cách sắp và từ khoá tìm của một lần xem danh sách, đã kiểm.
#[derive(Debug, Clone, Default)]
pub(crate) struct NoteListing {
    sort: NoteSort,
    q: Option<String>,
}

impl NoteListing {
    /// Theo lúc tạo, chỉ ghi chú có tiêu đề chứa `q` (đã kiểm: không rỗng, không quá `SEARCH_MAX_LENGTH`).
    pub(crate) fn search(q: Option<&str>) -> Self {
        NoteListing { sort: NoteSort::Created, q: q.map(str::to_owned) }
    }

    /// Kiểm `sort` / `q` và đổi tham số trang thành `PageRequest` theo cách sắp đã chọn (thứ tự mặc định của `order`
    /// phụ thuộc `sort`, nên hai việc đi cùng nhau: quên cái này thì không có `PageRequest`). Mọi lỗi báo một lần.
    pub(crate) fn parse(
        sort: Option<NoteSort>,
        q: Option<String>,
        page: SortChoicePageQuery,
    ) -> Result<(Self, PageRequest), Error> {
        let sort = sort.unwrap_or_default();
        let request = page.into_request(sort.default_order());
        // `q` rỗng (hay chỉ khoảng trắng) nghĩa là không tìm.
        let q = q.map(|q| q.trim().to_owned()).filter(|q| !q.is_empty());
        if q.as_ref().is_some_and(|q| q.chars().count() > SEARCH_MAX_LENGTH) {
            let too_long =
                FieldError::new("q", "length", "must be at most {max_length} characters long")
                    .with_param("max_length", SEARCH_MAX_LENGTH);
            return Err(match request {
                Ok(_) => Error::validation(vec![too_long]),
                Err(error) => error.with_field(too_long),
            });
        }
        Ok((NoteListing { sort, q }, request?))
    }
}

impl NoteService {
    /// Một trang ghi chú trong phạm vi `notes.read` của người gọi (cộng ghi chú được chia), theo `listing`.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        listing: &NoteListing,
        page: &PageRequest,
    ) -> Result<Page<Note>, Error> {
        let scope = principal.scope_on(
            tenant,
            &NOTES_READ,
            &NOTE_SHARES,
            Note::ID,
            Note::ORG_ID,
            Some(Note::OWNER_ID),
        )?;
        let read = tenant.db().read();
        let mut find = read.find::<Note>().filter(scope);
        // Tìm và sắp theo tiêu đề làm lộ tiêu đề (kết quả và thứ tự cho biết nó chứa gì): người thiếu
        // `notes.read_personal` mà với tới ghi chú người khác qua phạm vi chỉ tìm / sắp trên ghi chú của chính mình.
        let by_title = listing.q.is_some() || listing.sort == NoteSort::Title;
        if by_title && crate::personal::title_search_only_own(principal)? {
            find = find.filter(Note::OWNER_ID.eq(principal.user_id()));
        }
        if let Some(q) = &listing.q {
            // So trên cột đã `fold` (Rust tính lúc ghi) với chữ tìm cũng `fold`: không phân biệt hoa thường và dấu, cùng
            // kết quả trên SQLite và Postgres; `%`, `_`, `\` là chữ thường. Không dùng được index, nhưng chạy
            // TRONG phạm vi và thứ tự của index đã chọn, nên trang đầu dừng sớm khi có nhiều dòng khớp.
            find = find.filter(Note::TITLE_FOLDED.contains_verbatim(&fold(q)));
        }
        let mut page = match listing.sort {
            // Mặc định: `id` là UUIDv7 nên sắp theo `id` chính là theo lúc tạo; trang đi theo hai nhánh (của mình /
            // được chia) khi người gọi có chia sẻ.
            NoteSort::Created => find.page(Note::ID, page).await,
            NoteSort::Updated => {
                find.page_by(Note::UPDATED_AT, |note| note.updated_at, Note::ID, page).await
            }
            NoteSort::Title => {
                find.page_by(Note::TITLE, |note| note.title.clone(), Note::ID, page).await
            }
        }?;
        self.mask_all(tenant, principal, &mut page.data).await?;
        Ok(page)
    }
}
