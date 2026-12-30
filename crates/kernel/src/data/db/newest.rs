//! The newest row of each of several keys: one statement per chunk of keys.

use sea_orm::sea_query::{self, ExprTrait as _, Query, SelectStatement, UnionType};

use super::handle::Handle;
use super::query::{Find, read_rows};
use super::record::{Col, Record, qualified};
use super::value::DbValue;
use crate::error::Error;

/// Most keys one call takes: a page never needs more.
const MAX_KEYS: usize = 1000;
/// Most branches in one statement. SQLite refuses a compound `SELECT` of more than 500 terms
/// (`SQLITE_MAX_COMPOUND_SELECT`); both databases get the same chunks so they behave alike.
const BRANCHES_PER_STATEMENT: usize = 400;
/// Most bound values in one statement: under SQLite's 32 766 and Postgres's 65 535.
pub(crate) const BINDS_PER_STATEMENT: usize = 30_000;

impl<H: Handle, R: Record> Find<'_, H, R> {
    /// For each of `keys`, the matching row with the greatest `newest`; among rows tied on `newest`, the one with
    /// the greatest primary key (a UUIDv7 id: the later one), so the answer is stable. A `NULL` in `newest` counts as the greatest, as in [`order_desc`](Self::order_desc); filter it out when it means "not yet". A key with no row gives none; a key listed twice gives its row once.
    /// A `UNION ALL` with one branch per key that picks the newest primary key — `WHERE key = ? ORDER BY newest
    /// DESC, id DESC LIMIT 1` — and an outer fetch of those rows by primary key, so the cost is one index seek per
    /// key, however many rows each key has (a `MAX … GROUP BY` reads them all). Back it with an index on
    /// (`tenant_id`, `key`, `newest`, primary key). The record needs a primary key. The filters of this query (the handle's tenant
    /// included) apply to every branch.
    ///
    /// On a handle of every tenant (`sweep_all_tenants`) there is no tenant filter: the row is the newest *across all
    /// tenants* for that key.
    ///
    /// Rows come back in no particular order. At most 1 000 keys; no `order_*` / `limit` on this query. The keys
    /// run in chunks of 400 (SQLite takes at most 500 terms in a compound `SELECT`), and every branch repeats the
    /// filters of this query, plus once for the outer fetch (a long `is_in` list is one bound value, not one per element), so a chunk also stays under
    /// 30 000 bound values: a query whose own filter binds so
    /// many values that not even one key fits is refused with an error.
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
        self.forget_start();
        // Values one branch binds: those of this query's filters, plus the key.
        let base = self
            .handle
            .connection()
            .build(&self.statement)
            .values
            .map_or(0, |values| values.0.len());
        let chunk =
            BRANCHES_PER_STATEMENT.min(BINDS_PER_STATEMENT.saturating_sub(base) / (base + 1));
        if chunk == 0 {
            return Err(Error::internal(format!(
                "newest_per: the filters of the query bind {base} values; a statement would pass \
                 {BINDS_PER_STATEMENT}"
            )));
        }
        let Some(primary) = R::PRIMARY_KEY else {
            return Err(Error::internal("newest_per: the record has no primary key"));
        };
        let mut found = Vec::with_capacity(keys.len());
        let mut keys = keys.into_iter().peekable();
        while keys.peek().is_some() {
            let statement = self.union_of(key, newest, keys.by_ref().take(chunk), primary);
            found.extend(read_rows(self.handle, &statement, self.within, R::read).await?);
        }
        Ok(found)
    }

    // One statement per chunk: the rows `WHERE id IN (SELECT (<newest id of key 1>) UNION ALL SELECT (<newest id of
    // key 2>) …)`. Each branch is a scalar subquery that reads only the primary key — `WHERE key = ? ORDER BY newest
    // DESC, id DESC LIMIT 1` — so a branch is a few dozen bytes of SQL rather than one copy of every column, and the
    // database parses and plans far less text; the outer query then fetches the rows by primary key. A key with no
    // row gives a `NULL` branch, which `IN` ignores.
    fn union_of<K: DbValue, N: DbValue>(
        &self,
        key: Col<R, K>,
        newest: Col<R, N>,
        keys: impl Iterator<Item = K>,
        primary: &'static str,
    ) -> SelectStatement {
        // The filters without the column list, cloned once; each branch adds its key and the ordering.
        let mut slim = self.statement.clone();
        slim.clear_selects();
        slim.expr(qualified::<R>(primary));
        let mut union: Option<SelectStatement> = None;
        for value in keys {
            let mut branch = slim.clone();
            branch.and_where(key.sq().eq(value.into_value().0));
            super::order::by_column(
                &mut branch,
                newest,
                sea_query::Order::Desc,
                sea_query::NullOrdering::First,
                &self.present,
            );
            branch.order_by_expr(qualified::<R>(primary), sea_query::Order::Desc).limit(1);
            let mut outer = Query::select();
            outer.expr(sea_query::Expr::SubQuery(None, Box::new(branch.into())));
            match &mut union {
                None => union = Some(outer),
                Some(statement) => {
                    statement.union(UnionType::All, outer);
                }
            }
        }
        let mut rows = self.statement.clone();
        rows.and_where(qualified::<R>(primary).in_subquery(union.unwrap_or_else(Query::select)));
        rows
    }
}
