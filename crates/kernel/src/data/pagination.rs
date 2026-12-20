//! Pagination for every endpoint that returns a list: cursor-based, keyed on the ID.
//!
//! Every ID is a UUIDv7, so ID order is creation order. The next page is fetched as "the rows whose ID comes
//! after the last ID of the previous page"; the database goes straight to that spot using the primary key
//! index. Unlike `OFFSET n`:
//!
//! - the thousandth page is as fast as the first (no reading and discarding n rows);
//! - rows added while the client is paging do not cause duplicate or missing rows.
//!
//! Usage in a service (the `db` layer, `autoxide_kernel::db`):
//!
//! ```ignore
//! let page = tenant.db().read().find::<Note>().page(Note::ID, &request).await?;
//! ```
//!
//! Every list shares the three query parameters `limit`, `cursor`, `order` and the same response shape:
//! learn one endpoint and you know them all.
//!
//! A client that needs the total number of rows matching the filters (a counter tile, a tab badge) sends
//! `count=true`: the first page then also returns `pagination.total`. Counting is a separate `COUNT` query
//! on the same filters, run only when asked and only on the first page (later pages do not count again), so
//! paging stays cheap.
//!
//! A list sorted by another column (name, size...) uses `page_by`: the cursor then carries both the
//! value of that column and the ID ("keyset pagination"), and still goes straight to the spot to read using
//! an index on `(column, id)`, with the same two advantages. The endpoint declares its own `sort` parameter
//! (e.g. `sort=name`); the kernel handles the cursor.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use axum::Json;
use axum::response::{IntoResponse, Response};

use crate::error::{Error, FieldError};

mod memory;
mod natural;
mod page_schema;
mod params;
mod raw;
mod sort_choice;
pub use memory::page_of;
pub use natural::NaturalOrderPageQuery;
pub(crate) use raw::{
    fetch_statement_page, fetch_statement_page_filtered, try_map_page, with_filter_problems,
};
pub use sort_choice::SortChoicePageQuery;
// Giá trị cột sắp trong con trỏ: chỉ kernel dùng (tầng `db` đọc / ghi con trỏ). Khai `pub` trong mô-đun riêng tư vì
// hàm ẩn của trait niêm phong `db::GroupKey` nhắc tới nó; không có đường công khai.
mod sort_value;
pub(crate) use sort_value::SortValue;
/// Number of rows per page when the client gives no `limit`.
pub(crate) const DEFAULT_LIMIT: u32 = 50;
/// Maximum number of rows per page.
pub const MAX_LIMIT: u32 = 200;

/// Direction of a list's order: ascending or descending. What the list is ordered by (creation time,
/// position, name…) is said by each endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Order {
    /// Ascending (for creation time: oldest first).
    Asc,
    /// Descending (for creation time: newest first).
    #[default]
    Desc,
}

// Tham số query của mọi endpoint danh sách, đúng như client gửi (toàn chuỗi).
// Nhận chuỗi rồi tự kiểm ở `PageRequest::try_from` để lỗi nói rõ từng tham số sai
// gì, thay vì một câu chung của bộ phân tích query.
// Tài liệu OpenAPI của bốn tham số dựng tay ở `params.rs` (chung cho ba kiểu query), không bằng derive.
/// Query parameters shared by every list endpoint whose only order is creation time (newest first by default).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct PageQuery {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    pub limit: Option<String>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    pub cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    pub order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    pub count: Option<String>,
}

impl PageQuery {
    /// The query parameters exactly as a client sends them (all text, each optional).
    pub const fn new(limit: Option<String>, cursor: Option<String>, order: Option<String>) -> Self {
        PageQuery { limit, cursor, order, count: None }
    }

    /// Like [`PageQuery::new`], also asking for the total (`count=true`).
    #[must_use]
    pub fn with_count(mut self, count: bool) -> Self {
        self.count = Some(count.to_string());
        self
    }
}

/// A validated page request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRequest {
    limit: u32,
    position: Option<Position>,
    order: Order,
    /// The client asked for the total (`count=true`).
    count: bool,
    /// The order the cursor was issued for, when it came from a client (a `next_cursor`).
    issued: Option<Order>,
}

/// Where the next page starts: after the row with this ID, or (for a list sorted by another column) after
/// the row with this column value and this ID.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Position {
    Id(Uuid),
    Key(KeyCursor),
}

// Con trỏ không ký, không gắn khách: chỉ là vị trí (giá trị cột + id) trong truy vấn đã lọc theo khách và quyền của
// người gọi, nên client sửa nó hay dùng con trỏ của khách khác cũng không thấy dòng nào ngoài phạm vi của mình.
/// Cursor of a list sorted by column `column`: the column value and the ID of the last row of the previous
/// page. Sent to the client as base64url of JSON; the client treats it as an opaque string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KeyCursor {
    #[serde(rename = "c")]
    column: String,
    #[serde(rename = "v")]
    value: SortValue,
    id: Uuid,
    /// The order of the page that issued the cursor; a request with another `order` is refused.
    #[serde(rename = "o")]
    order: Order,
}

impl KeyCursor {
    fn encode(&self) -> String {
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).unwrap_or_default())
    }

    fn decode(raw: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(raw).ok()?;
        // Giá trị chữ chứa NUL: Postgres lỗi 500, SQLite thì không — coi như con trỏ hỏng.
        if crate::http::contains_nul_escape(&bytes) {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }
}

/// Cursor of a list ordered by something that is not one column (an aggregate such as a `SUM` of a `GROUP BY`):
/// the module builds a text `key` from the last item that orders the same way as the list, and the next page
/// starts after it ([`PageRequest::text_key_after`]). `column` names the ordering: a cursor whose name differs
/// is refused, so give each list its own name (e.g. include the dimension it ranks) when cursors must not be
/// reused across lists.
// Hạng thử nghiệm (`unstable::pagination::text_key_cursor`): lối thoát cấp thấp cho danh sách xếp theo giá trị gộp.
pub(crate) fn text_key_cursor(column: &str, key: &str, order: Order) -> String {
    KeyCursor {
        column: column.to_owned(),
        value: SortValue::Text(key.to_owned()),
        id: Uuid::nil(),
        order,
    }
    .encode()
}

/// The cursor of a page ordered by column `column` then ID (the db layer's `Find::page_by`).
pub(crate) fn key_cursor(column: &str, value: SortValue, id: Uuid, order: Order) -> String {
    KeyCursor { column: column.to_owned(), value, id, order }.encode()
}

/// The cursor of a page of a list sorted by ID, going `order`. The prefix (`a-` / `d-`) records the order, so
/// following it with another `order` is refused instead of silently skipping rows.
pub(crate) fn id_cursor(id: Uuid, order: Order) -> String {
    let prefix = match order {
        Order::Asc => "a-",
        Order::Desc => "d-",
    };
    format!("{prefix}{id}")
}

fn decode_id_cursor(raw: &str) -> Option<(Uuid, Order)> {
    let (order, id) = match raw.split_at_checked(2)? {
        ("a-", id) => (Order::Asc, id),
        ("d-", id) => (Order::Desc, id),
        _ => return None,
    };
    Some((Uuid::parse_str(id).ok()?, order))
}

fn order_name(order: Order) -> &'static str {
    match order {
        Order::Asc => "asc",
        Order::Desc => "desc",
    }
}

pub(crate) fn wrong_cursor() -> Error {
    Error::validation(vec![FieldError::new(
        "cursor",
        "invalid",
        "must be the `next_cursor` value of a previous page of the same list and sort, unchanged",
    )])
}

impl PageRequest {
    /// The first page. `limit` is clamped to the range `1..=MAX_LIMIT`.
    pub fn first(limit: u32, order: Order) -> Self {
        PageRequest {
            limit: limit.clamp(1, MAX_LIMIT),
            position: None,
            order,
            count: false,
            issued: None,
        }
    }

    /// Also asks for the total number of rows matching the filters (`pagination.total`).
    #[must_use]
    pub fn counted(mut self) -> Self {
        self.count = true;
        self
    }

    /// Whether to count the total for this page: the client asked, and this is the first page.
    pub fn wants_total(&self) -> bool {
        self.count && self.position.is_none()
    }

    /// The page after the row with ID `cursor`.
    pub fn after(mut self, cursor: Uuid) -> Self {
        self.position = Some(Position::Id(cursor));
        self.issued = None;
        self
    }

    /// Number of rows per page.
    pub fn limit(&self) -> u32 {
        self.limit
    }

    /// The cursor of a list sorted by ID (for `db::Find::page`): `None` on the first page; a cursor of a list
    /// sorted by another column is a 422 on `cursor`.
    pub(crate) fn id_cursor(&self) -> Result<Option<Uuid>, Error> {
        match &self.position {
            None => Ok(None),
            Some(Position::Id(id)) => Ok(Some(*id)),
            Some(Position::Key(_)) => Err(wrong_cursor()),
        }
    }

    /// The cursor's ID (list sorted by ID). `None` on the first page, or when the cursor belongs to a list
    /// sorted by another column.
    pub fn cursor(&self) -> Option<Uuid> {
        match &self.position {
            Some(Position::Id(id)) => Some(*id),
            _ => None,
        }
    }

    /// Direction of the list.
    pub fn order(&self) -> Order {
        self.order
    }

    /// The column value and ID after which the next page of a list ordered by `column` starts: `None` on the
    /// first page; a cursor of another list or ordering, or whose value does not fit the column (`fits`), is a
    /// 422 on `cursor` — a tampered value must not reach the database (Postgres fails comparing text with a
    /// number, SQLite does not).
    pub(crate) fn key_after(
        &self,
        column: &str,
        fits: impl Fn(&SortValue) -> bool,
    ) -> Result<Option<(SortValue, Uuid)>, Error> {
        match &self.position {
            None => Ok(None),
            Some(Position::Key(cursor)) if cursor.column == column && fits(&cursor.value) => {
                Ok(Some((cursor.value.clone(), cursor.id)))
            }
            Some(_) => Err(wrong_cursor()),
        }
    }

    /// The key of a `text_key_cursor` for the ordering `column`: `None` on the first page; a cursor of another
    /// list or ordering is a 422 on `cursor`.
    #[autoxide_macros::unstable_pub]
    pub fn text_key_after(&self, column: &str) -> Result<Option<String>, Error> {
        match &self.position {
            None => Ok(None),
            Some(Position::Key(cursor)) if cursor.column == column => match &cursor.value {
                SortValue::Text(key) => Ok(Some(key.clone())),
                _ => Err(wrong_cursor()),
            },
            Some(_) => Err(wrong_cursor()),
        }
    }
}

impl Default for PageRequest {
    fn default() -> Self {
        PageRequest::first(DEFAULT_LIMIT, Order::default())
    }
}

// `TryFrom`: phép đổi kiểu có thể thất bại. Handler viết
// `PageRequest::try_from(query)?` — tham số sai thành lỗi 422 có tên từng tham số.
impl TryFrom<PageQuery> for PageRequest {
    type Error = Error;

    fn try_from(query: PageQuery) -> Result<Self, Self::Error> {
        PageRequest::parse(query, Order::Desc)
    }
}

impl PageRequest {
    // Kiểm tham số trang; `order` bỏ trống thì lấy `default` (mỗi kiểu query một mặc định).
    fn parse(query: PageQuery, default: Order) -> Result<Self, Error> {
        let mut problems = Vec::new();

        let limit = match query.limit.as_deref().map(str::trim) {
            None | Some("") => DEFAULT_LIMIT,
            Some(raw) => match raw.parse::<u32>() {
                Ok(limit) if (1..=MAX_LIMIT).contains(&limit) => limit,
                _ => {
                    problems.push(
                        FieldError::new(
                            "limit",
                            "range",
                            "must be a whole number between 1 and {max_limit}",
                        )
                        .with_param("max_limit", MAX_LIMIT),
                    );
                    DEFAULT_LIMIT
                }
            },
        };
        let (position, issued) = match query.cursor.as_deref().map(str::trim) {
            None | Some("") => (None, None),
            Some(raw) => {
                match decode_id_cursor(raw).map(|(id, order)| (Position::Id(id), order)).or_else(
                    || KeyCursor::decode(raw).map(|key| (Position::Key(key.clone()), key.order)),
                ) {
                    Some((position, order)) => (Some(position), Some(order)),
                    None => {
                        problems.push(FieldError::new(
                            "cursor",
                            "invalid",
                            "must be the `next_cursor` value of a previous page, unchanged",
                        ));
                        (None, None)
                    }
                }
            }
        };
        let order = match query.order.as_deref().map(str::trim) {
            None | Some("") => default,
            Some("asc") => Order::Asc,
            Some("desc") => Order::Desc,
            Some(_) => {
                problems.push(FieldError::new("order", "invalid", "must be `asc` or `desc`"));
                default
            }
        };

        if let Some(issued) = issued
            && issued != order
        {
            problems.push(
                FieldError::new(
                    "cursor",
                    "order_mismatch",
                    "was issued for `order={issued}` but this request asks for `order={requested}`; keep the same `order` while following `next_cursor`",
                )
                .with_param("issued", order_name(issued))
                .with_param("requested", order_name(order)),
            );
        }

        let count = match query.count.as_deref().map(str::trim) {
            None | Some("" | "false") => false,
            Some("true") => true,
            Some(_) => {
                problems.push(FieldError::new("count", "invalid", "must be `true` or `false`"));
                false
            }
        };

        if problems.is_empty() {
            Ok(PageRequest { limit, position, order, count, issued })
        } else {
            Err(Error::validation(problems))
        }
    }
}

// Schema (`ToSchema`) viết ở `page_schema.rs`: như derive của utoipa, thêm chính kiểu `T` vào schema con.
/// One page of a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    /// The items of this page, in the requested order.
    pub data: Vec<T>,
    pub pagination: Pagination,
}

/// How to get the next page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct Pagination {
    /// The limit that was applied to this page.
    #[schema(example = 50)]
    pub limit: u32,
    /// Pass this as `cursor` to get the next page. `null` means this is the last
    /// page.
    pub next_cursor: Option<String>,
    /// Number of items matching the filters, over all pages. Only on the first page of a request
    /// with `count=true`; left out otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = 1234)]
    pub total: Option<u64>,
    /// Change feeds of offline sync only: where this page ends. Keep it and pass it as `cursor` on the next sync to
    /// continue after everything read so far; set on every page, also an empty one. Left out on other lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_cursor: Option<String>,
}

impl Pagination {
    /// The applied limit and the cursor of the next page (`None` on the last page).
    pub const fn new(limit: u32, next_cursor: Option<String>) -> Self {
        Pagination { limit, next_cursor, total: None, resume_cursor: None }
    }

    /// Also carries the total number of rows matching the filters.
    #[must_use]
    pub const fn with_total(mut self, total: Option<u64>) -> Self {
        self.total = total;
        self
    }

    /// Also carries where this page ends, for a change feed ([`resume_cursor`](Self::resume_cursor)).
    #[must_use]
    pub fn with_resume_cursor(mut self, cursor: Option<String>) -> Self {
        self.resume_cursor = cursor;
        self
    }
}

impl<T> Page<T> {
    /// Converts each row to another type (e.g. from a database row to the API's return type), keeping the
    /// page information.
    pub fn map<U>(self, convert: impl FnMut(T) -> U) -> Page<U> {
        Page { data: self.data.into_iter().map(convert).collect(), pagination: self.pagination }
    }
}

impl<T: Serialize> IntoResponse for Page<T> {
    fn into_response(self) -> Response {
        Json(self).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use crate::time::Timestamp;

    // Con trỏ khoá chữ (danh sách sắp theo tổng): đọc lại đúng khoá; con trỏ của thứ tự khác hay của id là 422.
    #[test]
    fn con_tro_khoa_chu_doc_lai_dung_va_tu_choi_thu_tu_khac() {
        let cursor = text_key_cursor("rank", "42\u{1f}/a", Order::Desc);
        let request = PageRequest::try_from(query(None, Some(&cursor), None)).unwrap();
        assert_eq!(request.text_key_after("rank").unwrap().as_deref(), Some("42\u{1f}/a"));
        assert_eq!(request.text_key_after("other").unwrap_err().fields()[0].field, "cursor");
        assert_eq!(PageRequest::default().text_key_after("rank").unwrap(), None);
        let by_id = PageRequest::default().after(Uuid::now_v7());
        assert!(by_id.text_key_after("rank").is_err());
    }

    // Con trỏ nhớ `order` của trang phát ra nó: gửi với `order` khác là 422 trên `cursor`, không đọc lệch trang.
    #[test]
    fn con_tro_gan_voi_order_da_phat_ra_no() {
        let id = Uuid::now_v7();
        for (issued, other) in [(Order::Desc, "asc"), (Order::Asc, "desc")] {
            let cursor = id_cursor(id, issued);
            let error = PageRequest::try_from(query(None, Some(&cursor), Some(other))).unwrap_err();
            let field = &error.fields()[0];
            assert_eq!((field.field.as_str(), field.code.as_str()), ("cursor", "order_mismatch"));
            let same = if issued == Order::Asc { "asc" } else { "desc" };
            let request = PageRequest::try_from(query(None, Some(&cursor), Some(same))).unwrap();
            assert_eq!(request.cursor(), Some(id));
        }
        // Bỏ trống `order` = mặc định (`desc`): khớp con trỏ `desc`, lệch con trỏ `asc`.
        assert!(
            PageRequest::try_from(query(None, Some(&id_cursor(id, Order::Desc)), None)).is_ok()
        );
        assert!(
            PageRequest::try_from(query(None, Some(&id_cursor(id, Order::Asc)), None)).is_err()
        );
        // UUID trần (con trỏ kiểu cũ) và rác đều là con trỏ sai.
        assert!(PageRequest::try_from(query(None, Some(&id.to_string()), None)).is_err());
        let by_key = key_cursor("size", SortValue::Integer(1), id, Order::Asc);
        assert!(PageRequest::try_from(query(None, Some(&by_key), Some("desc"))).is_err());
        assert!(PageRequest::try_from(query(None, Some(&by_key), Some("asc"))).is_ok());
    }

    fn query(limit: Option<&str>, cursor: Option<&str>, order: Option<&str>) -> PageQuery {
        PageQuery {
            limit: limit.map(str::to_owned),
            cursor: cursor.map(str::to_owned),
            order: order.map(str::to_owned),
            count: None,
        }
    }

    #[test]
    fn khong_neu_gi_thi_la_trang_dau_moi_nhat_truoc() {
        let request = PageRequest::try_from(PageQuery::default()).unwrap();
        assert_eq!((request.limit(), request.cursor(), request.order()), (50, None, Order::Desc));
        assert_eq!(request, PageRequest::default());
        assert_eq!(PageRequest::try_from(query(Some(""), Some(" "), Some(""))).unwrap(), request);
    }

    #[test]
    fn con_tro_theo_cot_doc_lai_duoc() {
        let cursor = KeyCursor {
            column: "name".to_owned(),
            value: SortValue::Text("ảnh 1".to_owned()),
            id: Uuid::now_v7(),
            order: Order::Desc,
        };
        let raw = cursor.encode();
        let request = PageRequest::try_from(query(None, Some(&raw), None)).unwrap();
        assert_eq!(request.position, Some(Position::Key(cursor)));
        assert_eq!(request.cursor(), None);
        let number = KeyCursor {
            column: "size".to_owned(),
            value: SortValue::Integer(-5),
            id: Uuid::nil(),
            order: Order::Desc,
        };
        assert_eq!(KeyCursor::decode(&number.encode()), Some(number));
        let time = Timestamp::from_unix_micros(1_700_000_000_123_456).unwrap();
        let time = KeyCursor {
            column: "at".to_owned(),
            value: SortValue::Time(time),
            id: Uuid::nil(),
            order: Order::Desc,
        };
        assert_eq!(KeyCursor::decode(&time.encode()), Some(time));
        // Chuỗi trông như ngày vẫn là chuỗi.
        let text = SortValue::Text("2024-01-01T00:00:00Z".to_owned());
        let text = KeyCursor {
            column: "name".to_owned(),
            value: text,
            id: Uuid::nil(),
            order: Order::Desc,
        };
        assert_eq!(KeyCursor::decode(&text.encode()), Some(text));
        assert!(PageRequest::try_from(query(None, Some("e30"), None)).is_err());
    }

    #[test]
    fn tham_so_hop_le_duoc_nhan() {
        let id = Uuid::now_v7();
        let request = PageRequest::try_from(query(
            Some("200"),
            Some(&id_cursor(id, Order::Asc)),
            Some("asc"),
        ))
        .unwrap();
        assert_eq!(
            (request.limit(), request.cursor(), request.order()),
            (200, Some(id), Order::Asc)
        );
        assert_eq!(PageRequest::try_from(query(Some("1"), None, Some("desc"))).unwrap().limit(), 1);
    }

    #[test]
    fn tham_so_sai_thanh_loi_422_neu_ten_tung_tham_so() {
        let error = PageRequest::try_from(query(Some("0"), Some("not-a-cursor"), Some("newest")))
            .unwrap_err();

        assert_eq!(error.kind(), ErrorKind::Validation);
        let fields: Vec<(&str, &str)> =
            error.fields().iter().map(|f| (f.field.as_str(), f.message.as_str())).collect();
        assert_eq!(
            fields,
            [
                ("limit", "must be a whole number between 1 and 200"),
                ("cursor", "must be the `next_cursor` value of a previous page, unchanged"),
                ("order", "must be `asc` or `desc`"),
            ]
        );
        for limit in ["201", "-1", "ten", "1.5"] {
            assert!(PageRequest::try_from(query(Some(limit), None, None)).is_err(), "{limit}");
        }
    }

    #[test]
    fn count_chi_dem_o_trang_dau() {
        let first = PageRequest::try_from(PageQuery::new(None, None, None).with_count(true));
        assert!(first.unwrap().wants_total());
        let next = PageQuery::new(None, Some(id_cursor(Uuid::now_v7(), Order::Desc)), None)
            .with_count(true);
        assert!(!PageRequest::try_from(next).unwrap().wants_total());
        assert!(!PageRequest::default().wants_total());
        assert!(PageRequest::default().counted().wants_total());
        let wrong = PageQuery { count: Some("yes".to_owned()), ..PageQuery::default() };
        let error = PageRequest::try_from(wrong).unwrap_err();
        assert_eq!(error.fields()[0].field, "count");
    }

    #[test]
    fn trang_dau_tao_bang_code_bi_kep_vao_khoang_hop_le() {
        assert_eq!(PageRequest::first(0, Order::Asc).limit(), 1);
        assert_eq!(PageRequest::first(10_000, Order::Asc).limit(), MAX_LIMIT);
        let id = Uuid::now_v7();
        assert_eq!(PageRequest::first(10, Order::Asc).after(id).cursor(), Some(id));
    }

    #[test]
    fn page_thanh_json_va_doi_kieu_duoc() {
        let page = Page { data: vec![1, 2], pagination: Pagination::new(2, Some("c".to_owned())) };

        let mapped = page.map(|number| number.to_string());

        assert_eq!(
            serde_json::to_value(&mapped).unwrap(),
            serde_json::json!({"data": ["1", "2"], "pagination": {"limit": 2, "next_cursor": "c"}})
        );
        let last =
            Page::<u8> { data: vec![], pagination: Pagination::new(2, None).with_total(Some(0)) };
        assert_eq!(
            serde_json::to_value(&last).unwrap()["pagination"],
            serde_json::json!({"limit": 2, "next_cursor": null, "total": 0})
        );
    }

    // Property test: con trỏ đi một vòng mã hoá / giải mã nguyên vẹn; chuỗi bất kỳ
    // làm con trỏ không bao giờ panic — hoặc là con trỏ hợp lệ, hoặc lỗi 422 `cursor`.
    fn sort_value() -> impl proptest::strategy::Strategy<Value = SortValue> {
        use proptest::prelude::*;
        prop_oneof![
            any::<i64>().prop_map(SortValue::Integer),
            "[^\\x00]{0,40}".prop_map(SortValue::Text),
            (0i64..4_102_444_800_000_000).prop_map(|micros| {
                SortValue::Time(Timestamp::from_unix_micros(micros).unwrap())
            }),
        ]
    }

    proptest::proptest! {
        #[test]
        fn con_tro_ma_hoa_roi_giai_ma_nguyen_ven(
            column in "[a-z_]{1,20}",
            value in sort_value(),
            id in proptest::prelude::any::<u128>(),
        ) {
            let cursor = KeyCursor { column, value, id: Uuid::from_u128(id), order: Order::Desc };
            proptest::prop_assert_eq!(KeyCursor::decode(&cursor.encode()), Some(cursor));
        }

        #[test]
        fn con_tro_rac_khong_panic(raw in "\\PC{0,120}") {
            let _ = KeyCursor::decode(&raw);
            let query = PageQuery::new(None, Some(raw.clone()), None);
            if let Err(error) = PageRequest::try_from(query) {
                proptest::prop_assert_eq!(error.fields()[0].field.as_str(), "cursor");
            }
        }
    }

    // Con trỏ của `Find::page_by` (cột + id): đọc lại đúng giá trị; con trỏ của cột khác, giá trị không hợp kiểu cột,
    // hay con trỏ theo id đều là 422 trên `cursor` — giá trị bị sửa không được tới database.
    #[test]
    fn con_tro_theo_cot_tu_choi_cot_khac_va_gia_tri_sai_kieu() {
        let id = Uuid::from_u128(7);
        let raw = key_cursor("size", SortValue::Integer(42), id, Order::Desc);
        assert_eq!(KeyCursor::decode(&raw).map(|cursor| cursor.column), Some("size".to_owned()));
        let request = PageRequest::try_from(query(None, Some(&raw), None)).unwrap();
        let integer = |value: &SortValue| matches!(value, SortValue::Integer(_));
        let text = |value: &SortValue| matches!(value, SortValue::Text(_));
        assert_eq!(request.key_after("size", integer).unwrap(), Some((SortValue::Integer(42), id)));
        assert_eq!(request.key_after("name", integer).unwrap_err().fields()[0].field, "cursor");
        assert_eq!(request.key_after("size", text).unwrap_err().fields()[0].field, "cursor");
        assert_eq!(request.key_after("name", text).unwrap_err().fields()[0].field, "cursor");
        assert_eq!(PageRequest::default().key_after("size", integer).unwrap(), None);
        let by_id = PageRequest::default().after(id);
        assert!(by_id.key_after("size", integer).is_err());
        // Danh sách sắp theo id: con trỏ id đọc lại; con trỏ theo cột là 422.
        assert_eq!(PageRequest::default().id_cursor().unwrap(), None);
        assert_eq!(by_id.id_cursor().unwrap(), Some(id));
        assert_eq!(request.id_cursor().unwrap_err().fields()[0].field, "cursor");
    }

    #[tokio::test]
    async fn trang_tra_ve_json() {
        let page = Page { data: vec![1, 2], pagination: Pagination::new(50, None) };
        let response = page.into_response();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["data"], serde_json::json!([1, 2]));
    }
}
