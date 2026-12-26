//! Walking the people a module holds data about ([`PersonalData::people`](super::PersonalData::people)), in the order of their ids.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use uuid::Uuid;

use crate::db::{Col, DbValue, Find, Handle, Record};
use crate::error::Error;

/// One page of the walk over the people a module holds data about: the ids after [`after`](Self::after), at most
/// [`limit`](Self::limit) of them.
#[derive(Clone, Debug)]
pub struct PeoplePage {
    after: Uuid,
    limit: u64,
    walk: Arc<Mutex<Walk>>,
}

/// What the pages of one walk share, so that each table is gone through once however many pages the walk has.
//
// Không có nó thì mỗi trang hỏi lại mọi bảng, mà một bảng có bộ lọc ít dòng khớp (nhật ký gửi đã bỏ nội dung) phải đọc tới hết ở MỖI trang.
#[derive(Debug, Default)]
struct Walk {
    /// By the statement that reads the source.
    sources: HashMap<String, Source>,
    failed: Vec<&'static str>,
}

/// The ids of one source read ahead of the page.
#[derive(Debug, Default)]
struct Source {
    /// `ahead` holds every id of the source after this one, up to its last.
    since: Uuid,
    ahead: Vec<Uuid>,
    /// Nothing comes after `ahead`.
    ended: bool,
}

impl PeoplePage {
    /// The page of at most `limit` ids after `after`; the nil id starts the walk.
    pub fn new(after: Uuid, limit: u64) -> Self {
        PeoplePage { after, limit, walk: Arc::default() }
    }

    /// The page after this one, whose last id was `last`.
    pub fn next(&self, last: Uuid) -> Self {
        PeoplePage { after: last, limit: self.limit, walk: Arc::clone(&self.walk) }
    }

    /// Only ids greater than this one belong to the page.
    pub fn after(&self) -> Uuid {
        self.after
    }

    /// The most ids the page holds.
    pub fn limit(&self) -> u64 {
        self.limit
    }

    /// The page read from `column` of the rows `find` selects: each id once, in order, `NULL` left out. An index starting
    /// with (`tenant_id`, `column`) serves it; on a table with a trash whose indexes are partial, ask once for the live rows
    /// and once for `only_deleted`, then [`merge`](Self::merge). The pages of a walk go through a source once: keep
    /// `find` the same from page to page.
    pub async fn read<H: Handle, R: Record, T: PersonColumn>(
        &self,
        mut find: Find<'_, H, R>,
        column: Col<R, T>,
    ) -> Result<Vec<Uuid>, Error> {
        let key = format!("{} {}", column.name(), find.fingerprint());
        // Lấy hẳn ra rồi cất lại: không giữ khoá qua `await`.
        let mut source = self.walk().sources.remove(&key).unwrap_or_default();
        if self.after < source.since {
            source = Source::default();
        }
        source.ahead.retain(|id| *id > self.after);
        source.since = self.after;
        let limit = usize::try_from(self.limit).unwrap_or(usize::MAX);
        // Còn đủ một trang thì chưa hỏi. Thiếu thì phải đọc tiếp dù còn vài ID: trả trang ngắn khi nguồn chưa hết là làm trang gộp bỏ sót.
        if !source.ended && source.ahead.len() < limit {
            let from = source.ahead.last().copied().unwrap_or(self.after);
            let rows = find
                .filter(column.gt(T::holding(from)))
                .select((column,))
                .group_by(column)
                .order_asc(column)
                .limit(self.limit)
                .all()
                .await?;
            source.ended = rows.len() < limit;
            source.ahead.extend(rows.into_iter().filter_map(|(id,)| id.person()));
        }
        let page = source.ahead.iter().take(limit).copied().collect();
        self.walk().sources.insert(key, source);
        Ok(page)
    }

    /// Modules that failed earlier in the walk are not asked again.
    pub(super) fn has_failed(&self, module: &str) -> bool {
        self.walk().failed.contains(&module)
    }

    pub(super) fn failed(&self, module: &'static str) {
        self.walk().failed.push(module);
    }

    fn walk(&self) -> MutexGuard<'_, Walk> {
        self.walk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The page of several sources: the first ids of all `parts`, each part being this same page of one source.
    //
    // Mỗi phần có những ID nhỏ nhất của nguồn đó, nên `limit` ID nhỏ nhất của hợp chắc chắn nằm trong các phần. Lọc lại `after`: nguồn trả ID
    // đã qua thì lượt đi không bao giờ dừng.
    pub fn merge(&self, parts: impl IntoIterator<Item = Vec<Uuid>>) -> Vec<Uuid> {
        let mut ids: Vec<Uuid> =
            parts.into_iter().flatten().filter(|id| *id > self.after).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.truncate(usize::try_from(self.limit).unwrap_or(usize::MAX));
        ids
    }
}

/// A column that holds the id of a user: `Uuid` or `Option<Uuid>`. Sealed.
pub trait PersonColumn: DbValue + sealed::Sealed {
    #[doc(hidden)]
    fn holding(id: Uuid) -> Self;
    #[doc(hidden)]
    fn person(self) -> Option<Uuid>;
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for uuid::Uuid {}
    impl Sealed for Option<uuid::Uuid> {}
}

impl PersonColumn for Uuid {
    fn holding(id: Uuid) -> Self {
        id
    }

    fn person(self) -> Option<Uuid> {
        Some(self)
    }
}

impl PersonColumn for Option<Uuid> {
    fn holding(id: Uuid) -> Self {
        Some(id)
    }

    fn person(self) -> Option<Uuid> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gop_trang_cua_nhieu_nguon() {
        let id = Uuid::from_u128;
        let page = PeoplePage::new(id(2), 3);
        let parts = [vec![id(3), id(5), id(9)], vec![], vec![id(1), id(2), id(5), id(4)]];
        assert_eq!(page.merge(parts), [id(3), id(4), id(5)]);
        assert!(page.merge([vec![id(1)], vec![id(2)]]).is_empty(), "không quay lại ID đã qua");
    }
}
