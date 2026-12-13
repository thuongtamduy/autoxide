//! The newest row of each of several keys, in one statement.

use sea_orm::sea_query::{self, Alias, ExprTrait as _, Query, SelectStatement, UnionType};

use super::handle::Handle;
use super::query::{Find, read_rows};
use super::record::{Col, Record};
use super::value::DbValue;
use crate::error::Error;

/// Most keys one call takes: the statement has one branch and one bound value per key, and a page never needs more.
const MAX_KEYS: usize = 1000;

impl<H: Handle, R: Record> Find<'_, H, R> {
    /// For each of `keys`, the matching row with the greatest `newest` (a key with no row gives none; among rows tied
    /// on `newest`, any one). One statement: a `UNION ALL` with one branch per key — `WHERE key = ? ORDER BY newest
    /// DESC LIMIT 1` — so the cost is one index seek per key, however many rows each key has (a `MAX … GROUP BY`
    /// reads them all). Back it with an index on (`tenant_id`, `key`, `newest`). The filters of this query (the
    /// handle's tenant included) apply to every branch.
    ///
    /// Rows come back in no particular order. At most 1 000 keys; no `order_*` / `limit` on this query.
    pub async fn newest_per<K: DbValue, N: DbValue>(
        mut self,
        key: Col<R, K>,
        keys: impl IntoIterator<Item = K>,
        newest: Col<R, N>,
    ) -> Result<Vec<R>, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.shaped {
            return Err(Error::internal("newest_per: the query already has an ORDER BY or LIMIT"));
        }
        let keys: Vec<K> = keys.into_iter().collect();
        if keys.len() > MAX_KEYS {
            return Err(Error::internal(format!(
                "newest_per: {} keys, at most {MAX_KEYS}",
                keys.len()
            )));
        }
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        self.settle();
        let mut union: Option<SelectStatement> = None;
        for (index, value) in keys.into_iter().enumerate() {
            let mut branch = self.statement.clone();
            branch
                .and_where(key.sq().eq(value.into_value().0))
                .order_by_expr(newest.sq(), sea_query::Order::Desc)
                .limit(1);
            // Each branch is a subquery of its own: SQLite takes no `ORDER BY … LIMIT` straight before `UNION`.
            let alias = Alias::new(format!("newest{index}"));
            let mut outer = Query::select();
            outer.from_subquery(branch, alias.clone());
            for column in R::COLUMNS {
                outer.expr(sea_query::Expr::col((alias.clone(), Alias::new(*column))));
            }
            match &mut union {
                None => union = Some(outer),
                Some(statement) => {
                    statement.union(UnionType::All, outer);
                }
            }
        }
        let Some(statement) = union else { return Ok(Vec::new()) };
        read_rows(self.handle, &statement, self.within, R::read).await
    }
}
