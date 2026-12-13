//! The newest row of each of several keys: one statement per chunk of keys.

use sea_orm::sea_query::{self, Alias, ExprTrait as _, Query, SelectStatement, UnionType};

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
const BINDS_PER_STATEMENT: usize = 30_000;

impl<H: Handle, R: Record> Find<'_, H, R> {
    /// For each of `keys`, the matching row with the greatest `newest`; among rows tied on `newest`, the one with
    /// the greatest primary key (a UUIDv7 id: the later one), so the answer is stable. A key with no row gives none.
    /// A `UNION ALL` with one branch per key — `WHERE key = ? ORDER BY newest DESC LIMIT 1` — so the cost is one
    /// index seek per key, however many rows each key has (a `MAX … GROUP BY` reads them all). Back it with an
    /// index on (`tenant_id`, `key`, `newest`). The filters of this query (the handle's tenant included) apply to
    /// every branch.
    ///
    /// On a handle of every tenant (`all_tenants`) there is no tenant filter: the row is the newest *across all
    /// tenants* for that key.
    ///
    /// Rows come back in no particular order. At most 1 000 keys; no `order_*` / `limit` on this query. The keys
    /// run in chunks of 400 (SQLite takes at most 500 terms in a compound `SELECT`), and every branch repeats the
    /// filters of this query (a long `is_in` list is one bound value, not one per element), so a chunk also stays under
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
        // Values one branch binds: those of this query's filters, plus the key.
        let base = self
            .handle
            .connection()
            .build(&self.statement)
            .values
            .map_or(0, |values| values.0.len());
        let chunk = BRANCHES_PER_STATEMENT.min(BINDS_PER_STATEMENT / (base + 1));
        if chunk == 0 {
            return Err(Error::internal(format!(
                "newest_per: the filters of the query bind {base} values; a statement would pass \
                 {BINDS_PER_STATEMENT}"
            )));
        }
        let mut found = Vec::with_capacity(keys.len());
        let mut keys = keys.into_iter().peekable();
        while keys.peek().is_some() {
            let statement = self.union_of(key, newest, keys.by_ref().take(chunk));
            found.extend(read_rows(self.handle, &statement, self.within, R::read).await?);
        }
        Ok(found)
    }

    // `UNION ALL` of one branch per key. Each branch is a subquery of its own: SQLite takes no
    // `ORDER BY … LIMIT` straight before `UNION`.
    fn union_of<K: DbValue, N: DbValue>(
        &self,
        key: Col<R, K>,
        newest: Col<R, N>,
        keys: impl Iterator<Item = K>,
    ) -> SelectStatement {
        let mut union: Option<SelectStatement> = None;
        for (index, value) in keys.enumerate() {
            let mut branch = self.statement.clone();
            branch
                .and_where(key.sq().eq(value.into_value().0))
                .order_by_expr(newest.sq(), sea_query::Order::Desc);
            if let Some(primary) = R::PRIMARY_KEY {
                branch.order_by_expr(qualified::<R>(primary), sea_query::Order::Desc);
            }
            branch.limit(1);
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
        union.unwrap_or_else(Query::select)
    }
}
