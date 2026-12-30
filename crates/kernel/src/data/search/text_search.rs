//! [`TextSearch`]: full-text search in a module's own list, the standard way for a table that can grow large.
//!
//! - **Stored form.** The module keeps a text column (by convention `search_text`) holding [`word_key`] of the
//!   searchable fields, written in the same statement as the fields themselves. The key is folded (lowercase, no
//!   diacritics: `Đà Lạt` → `da lat`), split into words at every character that is not a letter or digit, and
//!   wrapped in spaces: `" an nguyen example com "`.
//! - **Index.** The module's migration calls [`create_text_index`] for that column (and [`drop_text_index`] in
//!   `down`): an FTS5 `trigram` table on SQLite, a `pg_trgm` GIN index on Postgres, kept in step by the database.
//! - **Query.** [`TextQuery::parse`] splits what the user typed the same way. A row matches when **every word**
//!   typed is the start of a word of the row (`lat` finds `Đà Lạt`, `nguyen exa` finds `an.nguyen@example.com`;
//!   `at` does not find `Lạt`). Matching is `LIKE '% word%'` on the stored key, so both databases return exactly
//!   the same rows; the index only narrows the rows to check. Postgres decides itself from the column's
//!   statistics (a short word-key column estimates well); SQLite goes through the index only when a sample of
//!   the caller's own rows shows the text is rare enough for that to pay off.
//! - **Ranking with keyset pages.** A relevance score cannot be a keyset sort key (it depends on the text typed,
//!   not on the row), so results come in fixed tiers, each ordered by ID (`Find::page_tiers`): the words typed
//!   as whole words in that order, then as word starts in that order, then in any order. The cursor holds the
//!   tier and the last ID, so every page is a bounded query, with no `OFFSET`.
//! - **As a condition.** [`TextSearch::matches`] gives the same "matches what was typed" as a [`Cond`], for a list
//!   ordered by another column (price, date) and for counts.
//!
//! Tenant isolation: the index is shared by every tenant of the database, but a search only reads it joined back
//! to the source table under the caller's tenant condition (SQLite), or as a condition on the source table itself
//! (Postgres); the rows returned always come from the caller's tenant.

use uuid::Uuid;

use super::text_index::{TextColumn, contains, text_index};
use crate::db::{AcceptedBy, Col, Cond, Find, Handle, HasId, Record, rare_matches};
use crate::error::Error;
use crate::migration::Plan;
use crate::pagination::{Page, PageRequest};

/// Most words of a query that count; the rest are ignored (each word is one more condition).
const MAX_WORDS: usize = 8;

/// Longest query text, in characters; the rest is ignored.
const MAX_QUERY: usize = 200;

/// The stored search form of `text` (the value of a module's `search_text` column): [`fold`](super::fold)ed,
/// split into words at every character that is not a letter or digit, words joined by one space, with one space
/// before and after. Pass every searchable field joined by a space: `word_key(&format!("{email} {name}"))`.
/// If this function changes, every stored key must be recomputed (a migration).
pub fn word_key(text: &str) -> String {
    let words = words(text, usize::MAX);
    if words.is_empty() {
        return String::new();
    }
    format!(" {} ", words.join(" "))
}

// Từ của `text` sau khi `fold`: tách ở mọi ký tự không phải chữ hay số (dấu câu, `@`, `.`, `-`, khoảng trắng).
fn words(text: &str, most: usize) -> Vec<String> {
    super::fold(text)
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(most)
        .map(str::to_owned)
        .collect()
}

/// What the user typed, split into words the way [`word_key`] splits stored text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextQuery {
    words: Vec<String>,
}

impl TextQuery {
    /// The words of `text` (at most 8, from the first 200 characters); `None` when it has none (empty, or only
    /// punctuation): the caller then lists without searching.
    pub fn parse(text: &str) -> Option<Self> {
        let text: String = text.chars().take(MAX_QUERY).collect();
        let words = words(&text, MAX_WORDS);
        (!words.is_empty()).then_some(TextQuery { words })
    }

    /// The tier `key` (a value of [`word_key`]) falls in, 0 best, or `None` when it does not match: the same rule
    /// [`TextSearch::page`] applies in the database, for a short list filtered in memory (sort by the tier, then
    /// by the list's usual order).
    pub fn rank(&self, key: &str) -> Option<usize> {
        if !self.words.iter().all(|word| key.contains(&format!(" {word}"))) {
            return None;
        }
        self.tiers()
            .iter()
            .position(|tier| key.contains(tier.as_str()))
            .or(Some(self.tiers().len()))
    }

    // Cụm của từng tầng xếp hạng trước tầng "đủ từ, thứ tự bất kỳ": từ nguyên vẹn theo thứ tự gõ, rồi đầu từ theo
    // thứ tự gõ. Một từ thì tầng thứ hai là chính điều kiện "đủ từ": bỏ, khỏi chạy một câu không ra dòng mới.
    fn tiers(&self) -> Vec<String> {
        let phrase = format!(" {}", self.words.join(" "));
        let mut tiers = vec![format!("{phrase} ")];
        if self.words.len() > 1 {
            tiers.push(phrase);
        }
        tiers
    }

    // Từ dài nhất: điều kiện mọi tầng đều có, thường hiếm nhất — chỉ mục thu hẹp theo nó.
    fn longest(&self) -> &str {
        self.words.iter().max_by_key(|word| word.chars().count()).map_or("", String::as_str)
    }
}

/// Full-text search over one text column of a module's table (see the module documentation above). Declare it
/// once next to the record: `const SEARCH: TextSearch<UserRow> = TextSearch::new(UserRow::SEARCH_TEXT,
/// UserRow::ID);`.
pub struct TextSearch<R> {
    column: Col<R, String>,
    id: Col<R, Uuid>,
}

impl<R> Clone for TextSearch<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Copy for TextSearch<R> {}

impl<R: Record> TextSearch<R> {
    /// Search on `column` (holding [`word_key`], with an index from [`create_text_index`]); pages are keyed by
    /// `id` (the table's UUID primary key).
    pub const fn new(column: Col<R, String>, id: Col<R, Uuid>) -> Self {
        TextSearch { column, id }
    }

    fn target(&self) -> TextColumn {
        TextColumn { table: R::TABLE, column: self.column.name(), order: self.id.name() }
    }

    /// A page of the rows of `select` matching what the user typed (`q`): no `q`, or only whitespace, lists
    /// `select` as usual ([`Find::page`] by ID); text without any word (only punctuation) matches nothing;
    /// otherwise the rows matching every word, best tier first, by ID within a tier in the order the request asks
    /// (`order`). `limit`, `cursor` and `count` work as in every list. The other filters of `select` (status,
    /// parent…) apply as usual; `select` must not be ordered or limited already.
    pub async fn page<H: Handle>(
        &self,
        select: Find<'_, H, R>,
        q: Option<&str>,
        request: &PageRequest,
    ) -> Result<Page<R>, Error>
    where
        R: HasId,
    {
        let Some(text) = q.map(str::trim).filter(|text| !text.is_empty()) else {
            return select.page(self.id, request).await;
        };
        match TextQuery::parse(text) {
            Some(query) => self.ranked(select, &query, request).await,
            // Không có từ nào: không khớp dòng nào. Vẫn chạy câu (điều kiện luôn sai, database trả ngay) để lỗi đã ghi
            // trên `select` (phạm vi, handle) được báo như mọi danh sách.
            None => select.filter(Cond::any()).page(self.id, request).await,
        }
    }

    /// The condition "the row matches what the user typed (`q`)": the rows [`page`](Self::page) would list, without
    /// its ranking. Add it to any query of `R` — a list ordered by another column, a count, an export — next to the
    /// other conditions. No `q`, or only whitespace, matches every row; text without any word matches none.
    ///
    /// ```ignore
    /// let read = tenant.db().read();
    /// let matching = SEARCH.matches(&read, q).await?;
    /// let found = read.find::<ProductRow>().filter(ProductRow::ACTIVE.eq(true)).filter(matching.clone());
    /// let page = found.page_by(ProductRow::PRICE, |row| row.price, ProductRow::ID, &request).await?;
    /// let count = read.find::<ProductRow>().filter(matching).count().await?;
    /// ```
    ///
    /// Pass the handle the query runs on: on SQLite this reads a sample of its rows (one short query) to choose
    /// between the text index and the list's own index. The index serves the condition passed to `Find::filter`, or to
    /// `Sub::filter` of a subquery, alone or in a [`Cond::all`] group. Inside [`Cond::any`], negated, or on an `UPDATE` /
    /// `DELETE` of `R` itself the same rows match, but SQLite checks every row the other conditions leave.
    ///
    /// Text kept in a table of its own (the translations of a product) is searched through a subquery on it, which
    /// may stand anywhere in the condition, [`Cond::any`] and a negation included:
    ///
    /// ```ignore
    /// let texts = read.sub(TextRow::PRODUCT_ID).filter(TEXTS.matches(&read, q).await?);
    /// let found = read.find::<ProductRow>().filter(ProductRow::ID.exists_in(texts, TextRow::PRODUCT_ID));
    /// ```
    pub async fn matches<H: Handle>(&self, handle: &H, q: Option<&str>) -> Result<Cond<R>, Error>
    where
        R::Scope: AcceptedBy<H::Access>,
    {
        let Some(text) = q.map(str::trim).filter(|text| !text.is_empty()) else {
            return Ok(Cond::all());
        };
        match TextQuery::parse(text) {
            Some(query) => self.every_word(handle, &query).await,
            None => Ok(Cond::any()),
        }
    }

    fn contains(&self, key: &str) -> Cond<R> {
        Cond::wrap(contains(self.target(), key))
    }

    // Điều kiện "có từ này ở đầu một từ" cho mọi từ gõ, kèm dòng khớp của chỉ mục khi đi từ đó là đáng.
    async fn every_word<H: Handle>(&self, handle: &H, query: &TextQuery) -> Result<Cond<R>, Error> {
        let longest = format!(" {}", query.longest());
        let matches = rare_matches::<H, R>(handle, self.target(), &longest).await?;
        let every = query
            .words
            .iter()
            .fold(Cond::all(), |every, word| every.with(self.contains(&format!(" {word}"))));
        Ok(every.starting_from(matches.map(Box::new)))
    }

    // Trang theo tầng khớp của `query`.
    async fn ranked<H: Handle>(
        &self,
        select: Find<'_, H, R>,
        query: &TextQuery,
        request: &PageRequest,
    ) -> Result<Page<R>, Error>
    where
        R: HasId,
    {
        let mut every = self.every_word(select.handle, query).await?;
        // Dòng khớp của chỉ mục áp cho cả câu, không chỉ tầng "đủ từ": mọi tầng đều kéo theo "đủ từ".
        let matches = every.matching_rows.take();
        let select = select.filter(Cond::all().starting_from(matches));
        // Tầng cụm chỉ mang cụm (cụm đã kéo theo mọi từ): thêm điều kiện thừa thì Postgres nhân độ chọn lọc, ước vài
        // dòng và quét cả bảng (đo: 0,06 → 7 ms). SQLite đã nối FTS5 vào `FROM` khi đáng, điều kiện nào cũng đúng.
        let mut tiers: Vec<Cond<R>> =
            query.tiers().iter().map(|phrase| self.contains(phrase)).collect();
        tiers.push(every);
        select.page_tiers(&tiers, self.id, request).await
    }
}

/// Adds the steps that create the "contains" index of `table.column` (a column holding [`word_key`]) to `plan`,
/// in the module's migration `up`, after the table: an FTS5 `trigram` table `<table>_<column>_text` kept in step
/// by triggers (SQLite), a GIN `gin_trgm_ops` index of that name (Postgres; skipped with a warning when the
/// `pg_trgm` extension cannot be installed — search stays correct and scans). Rows already in the table are
/// indexed.
pub fn create_text_index(plan: &mut Plan, table: &'static str, column: &'static str) {
    let target = TextColumn { table, column, order: "id" };
    text_index(db_backend(plan.backend())).create(plan, target);
}

/// Adds the steps that remove what [`create_text_index`] made to `plan` (migration `down`, before dropping the
/// table).
pub fn drop_text_index(plan: &mut Plan, table: &'static str, column: &'static str) {
    let target = TextColumn { table, column, order: "id" };
    text_index(db_backend(plan.backend())).drop(plan, target);
}

fn db_backend(backend: crate::config::DatabaseBackend) -> sea_orm::DbBackend {
    match backend {
        crate::config::DatabaseBackend::Sqlite => sea_orm::DbBackend::Sqlite,
        crate::config::DatabaseBackend::Postgres => sea_orm::DbBackend::Postgres,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn khoa_tu_tach_o_ky_tu_khong_phai_chu_so() {
        assert_eq!(
            word_key("an.nguyen@example.com Nguyễn Văn An"),
            " an nguyen example com nguyen van an "
        );
        assert_eq!(word_key("Chi nhánh Q.1 — Đà Lạt"), " chi nhanh q 1 da lat ");
        assert_eq!(word_key(" ,.- "), "");
        assert_eq!(word_key("東京 店"), " 東京 店 ");
    }

    #[test]
    fn tu_tim_tach_nhu_khoa_va_gioi_han() {
        assert_eq!(TextQuery::parse("  ,; "), None);
        let query = TextQuery::parse("Đà-Lạt").unwrap();
        assert_eq!(query.words, ["da", "lat"]);
        let many = TextQuery::parse("a b c d e f g h i j").unwrap();
        assert_eq!(many.words.len(), MAX_WORDS);
        assert_eq!(TextQuery::parse("ab cdef x").unwrap().longest(), "cdef");
    }

    #[test]
    fn xep_tang_theo_dau_tu() {
        let key = word_key("Nguyễn Văn An an.nguyen@example.com");
        let rank = |text: &str| TextQuery::parse(text).unwrap().rank(&key);
        assert_eq!(rank("an"), Some(0), "nguyên một từ");
        assert_eq!(rank("ngu"), Some(1), "đầu từ (một từ: tầng 'đủ từ')");
        assert_eq!(rank("van an"), Some(0), "cụm nguyên từ, đúng thứ tự");
        assert_eq!(rank("van a"), Some(1), "cụm, từ cuối là đầu từ");
        assert_eq!(rank("an van"), Some(2), "đủ từ, khác thứ tự");
        assert_eq!(rank("guyen"), None, "giữa từ không khớp");
        assert_eq!(rank("an x"), None, "thiếu một từ");
        assert_eq!(rank("DA LAT"), None);
        assert_eq!(TextQuery::parse("da lat").unwrap().rank(&word_key("Đà Lạt")), Some(0));
    }
}
