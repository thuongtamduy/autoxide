//! Subqueries in conditions: `in_sub`, `exists_in`, subqueries on kernel index tables, and where a subquery came
//! from (`SubOrigin`), which the outermost query checks so that it never uses another tenant's subquery.

use sea_orm::sea_query::{self, Alias, ExprTrait as _};
use uuid::Uuid;

use super::super::value::DbValue;
use super::{Col, Cond, Record, cond, global_refused, outside_control_plane, table};
use crate::error::Error;

impl<R: Record, T: DbValue> Col<R, T> {
    /// `column IN (subquery)`. The subquery comes from the same handle (`handle.sub(…)`), so it is filtered by
    /// tenant like every other query.
    pub fn in_sub<S: Record>(self, sub: super::super::query::Sub<S, T>) -> Cond<R> {
        let mut condition = Cond::wrap(self.sq().in_subquery(sub.statement));
        condition.subs = sub.subs;
        condition
    }

    /// `EXISTS (subquery AND inner = column)`: the outer row matches when `sub` has a row whose `inner` equals this
    /// column (a correlated semi-join). Same rows as [`in_sub`](Self::in_sub) with a subquery selecting `inner`, and
    /// the same tenant rule: `sub` comes from the same handle (`handle.sub(…)`), already filtered by tenant, and a query
    /// of another handle refuses it.
    ///
    /// Choose it over `in_sub` for one page of a keyset list (`Find::page`) filtered by a subquery that matches many
    /// rows (e.g. the members of a large unit): SQLite builds the whole result of an `IN` subquery for every page,
    /// while `EXISTS` looks up only the rows of the page through an index on `inner`. Keep `in_sub` everywhere else.
    /// `S` must be another table than `R`: a subquery on the outer table cannot name the outer row, so the query fails.
    ///
    /// A subquery filtered by text ([`TextSearch::matches`](crate::search::TextSearch::matches)) that is rare is asked
    /// as the list of the matching rows' `inner` instead, read once from the text index: the same rows.
    pub fn exists_in<S: Record, U>(
        self,
        sub: super::super::query::Sub<S, U>,
        inner: Col<S, T>,
    ) -> Cond<R> {
        let (mut statement, narrowed) = (sub.statement, sub.narrowed);
        let mut condition = if narrowed {
            // `NULL IN (…)`, hay danh sách có `NULL`, cho ra `NULL` chứ không phải "không": `!` của nó mất dòng mà `NOT EXISTS`
            // giữ. Bỏ `NULL` ở cả hai vế thì hai dạng giống hệt, cả khi bị phủ định.
            statement.clear_selects().expr(inner.sq()).and_where(inner.sq().is_not_null());
            Cond::wrap(self.sq().is_not_null().and(self.sq().in_subquery(statement)))
        } else {
            statement.and_where(inner.sq().equals((table::<R>(), Alias::new(self.name))));
            Cond::wrap(sea_query::Expr::exists(statement))
        };
        condition.subs = sub.subs;
        // Cùng một bảng: tên cột đủ tên bảng ở câu con chỉ tới dòng của câu con, điều kiện tương quan thành luôn đúng
        // — từ chối thay vì trả sai.
        if S::TABLE == R::TABLE {
            condition.subs.push(SubOrigin::SameTable(R::TABLE));
        }
        condition
    }
}

// Cột UUID, kể cả cột cho phép NULL (`Option<Uuid>`: dòng NULL không bao giờ nằm `IN` câu con).
impl<R: Record, K: super::super::value::UuidKey> Col<R, K> {
    // `column IN (câu con trên bảng của kernel)` — chỉ mục nhãn, chỉ mục trường tự định nghĩa, nhánh của cây tổ chức.
    // Bộ lọc khách của câu con và nguồn gốc của điều kiện cùng lấy từ `tenant` ở đây (không nhờ người gọi), nên luôn
    // khớp nhau: query của handle khách khác (hay "mọi khách") từ chối điều kiện, như `Queries::sub`.
    pub(crate) fn in_kernel_sub(
        self,
        statement: sea_query::SelectStatement,
        tenant: &crate::tenancy::TenantContext,
    ) -> Cond<R> {
        let statement = scope_kernel_sub(statement, tenant);
        let mut condition = Cond::wrap(self.sq().in_subquery(statement));
        condition.subs = vec![SubOrigin::Handle(Some(tenant.id().as_uuid()), false)];
        condition
    }
}

impl<R: Record> Col<R, Uuid> {
    // `other OR column IN (câu con trên bảng của kernel)` với gợi ý tách cho trang (`Cond::either`): câu con chọn
    // đúng một cột tên `key`; bộ lọc khách và nguồn gốc như `in_kernel_sub`.
    pub(crate) fn or_in_kernel_sub(
        self,
        other: Cond<R>,
        statement: sea_query::SelectStatement,
        key: &'static str,
        tenant: &crate::tenancy::TenantContext,
    ) -> Cond<R> {
        let keys = cond::Keys {
            table: R::TABLE,
            id: self.name(),
            statement: scope_kernel_sub(statement, tenant),
            key,
        };
        Cond::either(other, keys, vec![SubOrigin::Handle(Some(tenant.id().as_uuid()), false)])
    }
}

// Bộ lọc khách của câu con trên một bảng chỉ mục của kernel (cột `tenant_id` của bảng duy nhất trong `FROM`).
fn scope_kernel_sub(
    mut statement: sea_query::SelectStatement,
    tenant: &crate::tenancy::TenantContext,
) -> sea_query::SelectStatement {
    statement.and_where(sea_query::Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()));
    statement
}

/// Where a subquery inside a condition or an expression came from: the handle of tenant `Some(t)` (or of all
/// tenants, `None`), or a subquery the kernel refused (a global record on a table not registered as
/// control-plane). A query refuses a subquery of another handle, and every refused one.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubOrigin {
    /// The tenant of the handle (`None`: control plane, all tenants) and whether it is a `ControlPlane::tenant`
    /// handle (control-plane tables only): a subquery is only used in a query of the same kind of handle.
    Handle(Option<Uuid>, bool),
    Refused(&'static str),
    /// A tenant record on a non-control-plane table, from a handle of `ControlPlane::tenant`.
    OutsideControlPlane(&'static str),
    /// A correlated subquery ([`Col::exists_in`]) on the same table as the outer query.
    SameTable(&'static str),
}

pub(crate) type Subs = Vec<SubOrigin>;

/// The error when a condition carries a subquery of another handle, or a refused one.
pub(crate) fn foreign_sub(
    subs: &[SubOrigin],
    access: &impl super::super::handle::Access,
) -> Option<Error> {
    let (tenant, control) = (access.tenant(), access.control_plane_rows());
    subs.iter().find_map(|sub| match sub {
        SubOrigin::Handle(origin, kind) if *origin == tenant && *kind == control => None,
        SubOrigin::Handle(..) => Some(Error::internal(
            "a subquery built from another handle (another tenant, or all tenants) is used in this query",
        )),
        SubOrigin::Refused(table) => Some(global_refused(table)),
        SubOrigin::OutsideControlPlane(table) => Some(outside_control_plane(table)),
        SubOrigin::SameTable(table) => Some(Error::internal(format!(
            "`exists_in` on `{table}` with a subquery on the same table: the subquery cannot name the outer row"
        ))),
    })
}
