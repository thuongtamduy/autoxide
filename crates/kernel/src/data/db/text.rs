//! Starting a [`Find`] from the kernel's "contains" index of a text column (`search::text_index`, SQLite FTS5
//! `trigram`), or a subquery ([`Sub`]) on that table, for a condition of [`TextSearch`](crate::search::TextSearch) that
//! carries one (`Cond::matching_rows`).

use sea_orm::sea_query::{Alias, Asterisk, Condition, Expr, Query, SelectStatement};

use super::handle::{Access as _, Handle};
use super::query::{Find, Sub};
use super::record::{Record, Scope as _, table, tenant_filter};
use crate::error::Error;
use crate::search::text_index::{TextColumn, text_index};

/// The `rowid`s of the rows of `R` whose column `target` may contain `key`, when a query on `handle` should start from
/// them ([`TextIndex::rare_matches`](crate::search::text_index::TextIndex::rare_matches)).
//
// Câu mẫu chạy trên pool đọc thô (không qua chốt chặn khách) nên tự lọc theo khách của handle ở đây. Handle của
// transaction không có pool đọc: giữ kế hoạch thường.
pub(crate) async fn rare_matches<H: Handle, R: Record>(
    handle: &H,
    target: TextColumn,
    key: &str,
) -> Result<Option<SelectStatement>, Error> {
    let connection = handle.connection();
    let Some(pool) = connection.read_pool() else { return Ok(None) };
    let mut scope = Condition::all();
    if let Some(tenant) = handle.access().tenant().filter(|_| R::Scope::TENANT) {
        scope = scope.add(tenant_filter::<R>(tenant));
    }
    Ok(text_index(connection.backend()).rare_matches(pool, target, key, scope).await?)
}

// Thay FROM của `statement` (câu đọc bảng `R`, hay câu con trên nó) bằng dòng của `R` có `rowid` trong `matches`; `tenant`:
// khách của handle. Xem `Find::start_from`.
fn narrow<R: Record>(
    statement: &mut SelectStatement,
    matches: SelectStatement,
    tenant: Option<uuid::Uuid>,
) {
    let table = R::TABLE;
    let mut rows = Query::select();
    rows.column((Alias::new(table), Asterisk))
        .from_subquery(matches, Alias::new("m"))
        .cross_join(Alias::new(table))
        .and_where(Expr::cust(format!("\"{table}\".rowid = \"m\".\"rowid\"")));
    if let Some(tenant) = tenant {
        rows.and_where(tenant_filter::<R>(tenant));
    }
    statement.from_clear().from_subquery(rows, Alias::new(table));
}

impl<S: Record, T> Sub<S, T> {
    // Như `Find::start_from`, cho câu con. Câu con đã thu hẹp KHÔNG được làm câu tương quan (`EXISTS` hỏi lại chỉ mục cho từng
    // dòng của câu ngoài): `Col::exists_in` đổi nó thành danh sách khoá, database dựng một lần cho cả câu.
    pub(super) fn start_from(&mut self, matches: SelectStatement) {
        narrow::<S>(&mut self.statement, matches, self.tenant);
        self.narrowed = true;
    }
}

impl<H: Handle, R: Record> Find<'_, H, R> {
    // Đổi FROM của câu thành "dòng khớp chỉ mục trước, rồi tra bảng theo `rowid`". `matches`: câu chọn `rowid` từ bảng
    // FTS5 của chính bảng `R` (`TextSearch<R>` dựng). Chỉ để nhanh: điều kiện "chứa" vẫn nằm trong câu và quyết kết quả.
    //
    // Bộ lập kế hoạch của SQLite (build với STAT4 + QPSG) không đoán được số dòng khớp FTS5 và luôn chọn đi theo index
    // (tenant_id, …): `CROSS JOIN` buộc thứ tự. Bảng con mang đúng tên bảng gốc nên mọi phần còn lại của câu (khách,
    // phạm vi, `LIKE`, sắp, JOIN) giữ nguyên. Bảng con cũng lọc theo khách của handle: chốt chặn khách của lớp `db` đòi
    // mỗi lần dùng bảng cấp khách mang bộ lọc khách riêng.
    pub(super) fn start_from(&mut self, matches: SelectStatement) {
        narrow::<R>(&mut self.statement, matches, self.tenant);
        self.narrowed = true;
    }

    // Trả FROM về bảng gốc, cho cách đọc lặp câu nhiều lần (`newest_per`: mỗi khoá một nhánh): nhánh nào cũng đọc lại chỉ
    // mục thì chậm hơn, và chốt chặn khách chỉ nhận chỉ mục một lần trong câu. Kết quả không đổi: `LIKE` vẫn trong câu.
    pub(super) fn forget_start(&mut self) {
        if std::mem::take(&mut self.narrowed) {
            self.statement.from_clear().from(table::<R>());
        }
    }
}
