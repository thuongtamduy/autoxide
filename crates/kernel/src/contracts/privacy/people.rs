//! Walking the people a module holds data about ([`PersonalData::people`](super::PersonalData::people)), in the order of their ids.

use uuid::Uuid;

use crate::db::{Col, DbValue, Find, Handle, Record};
use crate::error::Error;

/// One page of the walk over the people a module holds data about: the ids after [`after`](Self::after), at most
/// [`limit`](Self::limit) of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeoplePage {
    after: Uuid,
    limit: u64,
}

impl PeoplePage {
    /// The page of at most `limit` ids after `after`; the nil id starts the walk.
    pub fn new(after: Uuid, limit: u64) -> Self {
        PeoplePage { after, limit }
    }

    /// Only ids greater than this one belong to the page.
    pub fn after(&self) -> Uuid {
        self.after
    }

    /// The most ids the page holds.
    pub fn limit(&self) -> u64 {
        self.limit
    }

    /// The page read from `column` of the rows `find` selects: each id once, in order, `NULL` left out. Keep the filters of
    /// `find` to what an index starting with (`tenant_id`, `column`) serves; on a table with a trash whose indexes are
    /// partial, ask once for the live rows and once for `only_deleted`, then [`merge`](Self::merge).
    pub async fn read<H: Handle, R: Record, T: PersonColumn>(
        &self,
        find: Find<'_, H, R>,
        column: Col<R, T>,
    ) -> Result<Vec<Uuid>, Error> {
        let rows = find
            .filter(column.gt(T::holding(self.after)))
            .select((column,))
            .group_by(column)
            .order_asc(column)
            .limit(self.limit)
            .all()
            .await?;
        Ok(rows.into_iter().filter_map(|(id,)| id.person()).collect())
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
