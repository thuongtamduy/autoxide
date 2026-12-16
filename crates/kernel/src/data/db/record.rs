//! Records, typed columns, conditions and expressions.

use std::marker::PhantomData;

use sea_orm::sea_query::{self, Alias, ExprTrait as _, Func, LikeExpr};
use uuid::Uuid;

use super::value::{DbValue, Row};
use crate::error::Error;

mod cond;
pub use cond::Cond;
pub(crate) use cond::{Keys, Split};

mod sealed {
    pub trait Sealed {}
}

/// Whether a record belongs to one tenant ([`Tenant`]) or to the control plane ([`Global`]). Sealed: there
/// are exactly these two.
pub trait Scope: sealed::Sealed + Send + Sync + 'static {
    /// `true` for [`Tenant`].
    const TENANT: bool;
}

/// Scope of a tenant table: it has `tenant_id`, and every query through a tenant handle is filtered by it.
#[derive(Debug)]
#[non_exhaustive]
pub enum Tenant {}

/// Scope of a control-plane table (no `tenant_id`).
#[derive(Debug)]
#[non_exhaustive]
pub enum Global {}

impl sealed::Sealed for Tenant {}
impl sealed::Sealed for Global {}

impl Scope for Tenant {
    const TENANT: bool = true;
}

impl Scope for Global {
    const TENANT: bool = false;
}

/// A row of one module table. Written by `#[derive(Record)]`, never by hand: the derive checks at compile
/// time that the table belongs to the module (`<module>_…`), that the scope is declared, and that a tenant
/// record has `tenant_id: TenantKey`.
pub trait Record: crate::__private::RecordSeal + Sized + Send + Sync + 'static {
    /// Table name.
    const TABLE: &'static str;
    /// [`Tenant`] or [`Global`].
    type Scope: Scope;
    /// Column names, in field order.
    const COLUMNS: &'static [&'static str];
    /// Whether each column is nullable (an `Option` field), in field order.
    const NULLABLE: &'static [bool];
    /// The primary key column, when declared with `#[record(primary_key)]`.
    const PRIMARY_KEY: Option<&'static str>;
    /// Whether the table has a trash (`#[record(soft_delete)]`): reads hide trashed rows unless asked
    /// ([`SoftDelete`](super::SoftDelete)).
    const SOFT_DELETE: bool;

    /// The value of `tenant_id` of a tenant record; `None` for a global record.
    #[doc(hidden)]
    fn tenant_of(&self) -> Option<Uuid>;
    /// Reads one row whose columns come in [`COLUMNS`](Self::COLUMNS) order.
    #[doc(hidden)]
    fn read(row: &Row<'_>) -> Result<Self, Error>;
    /// The values of the fields, in [`COLUMNS`](Self::COLUMNS) order.
    #[doc(hidden)]
    fn values(self) -> Vec<super::Value>;
}

pub(crate) fn table<R: Record>() -> Alias {
    Alias::new(R::TABLE)
}

pub(crate) fn qualified<R: Record>(column: &str) -> sea_query::Expr {
    sea_query::Expr::col((table::<R>(), Alias::new(column)))
}

pub(crate) fn tenant_filter<R: Record>(tenant: Uuid) -> sea_query::Expr {
    qualified::<R>("tenant_id").eq(tenant)
}

/// A typed column of record `R` holding `T`: `Note::TITLE: Col<Note, String>`, so `Note::TITLE.eq(42)` does
/// not compile. The derive writes one constant per field.
pub struct Col<R, T> {
    name: &'static str,
    // `fn() -> (R, T)`: đánh dấu kiểu mà không giữ giá trị nào; dạng hàm để `Col` luôn `Send + Sync + Copy`
    // bất kể `R`, `T` là gì.
    _marker: PhantomData<fn() -> (R, T)>,
}

impl<R, T> Clone for Col<R, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R, T> Copy for Col<R, T> {}

impl<R, T> std::fmt::Debug for Col<R, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Col").field(&self.name).finish()
    }
}

/// A column with its value type erased, for lists of columns of different types (conflict targets).
pub struct ColName<R> {
    pub(crate) name: &'static str,
    _marker: PhantomData<fn() -> R>,
}

impl<R> Clone for ColName<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Copy for ColName<R> {}

impl<R: Record, T: DbValue> Col<R, T> {
    /// Column `name` (used by the derive).
    #[doc(hidden)]
    pub const fn new(name: &'static str) -> Self {
        Col { name, _marker: PhantomData }
    }

    /// The column name.
    pub const fn name(self) -> &'static str {
        self.name
    }

    /// This column in a conflict target (`on_conflict_do_nothing([R::A.key(), R::B.key()])`).
    pub const fn key(self) -> ColName<R> {
        ColName { name: self.name, _marker: PhantomData }
    }

    pub(crate) fn sq(self) -> sea_query::Expr {
        qualified::<R>(self.name)
    }

    /// The column as an expression (arithmetic, `case_when`, aggregates).
    pub fn expr(self) -> Expr<R, T> {
        Expr::wrap(self.sq())
    }

    /// `column = value`.
    pub fn eq(self, value: T) -> Cond<R> {
        Cond::wrap(self.sq().eq(value.into_value().0))
    }

    /// `column <> value`.
    pub fn ne(self, value: T) -> Cond<R> {
        Cond::wrap(self.sq().ne(value.into_value().0))
    }

    /// `column > value`.
    pub fn gt(self, value: T) -> Cond<R> {
        Cond::wrap(self.sq().gt(value.into_value().0))
    }

    /// `column >= value`.
    pub fn gte(self, value: T) -> Cond<R> {
        Cond::wrap(self.sq().gte(value.into_value().0))
    }

    /// `column < value`.
    pub fn lt(self, value: T) -> Cond<R> {
        Cond::wrap(self.sq().lt(value.into_value().0))
    }

    /// `column <= value`.
    pub fn lte(self, value: T) -> Cond<R> {
        Cond::wrap(self.sq().lte(value.into_value().0))
    }

    /// `column IN (values)`; an empty list matches no row. Any length: a long list of `Uuid`, integers or text
    /// (over a thousand values, no `NULL`) is sent as one parameter, so it stays under the databases' limit on
    /// parameters per statement (32 766 on SQLite). Inside [`Expr::case_when`] the list is sent value by value.
    pub fn is_in(self, values: impl IntoIterator<Item = T>) -> Cond<R> {
        let values: Vec<sea_query::Value> =
            values.into_iter().map(|value| value.into_value().0).collect();
        Cond::is_in(self.sq(), values)
    }

    /// `column IS NULL`.
    pub fn is_null(self) -> Cond<R> {
        Cond::wrap(self.sq().is_null())
    }

    /// `column IS NOT NULL`.
    pub fn is_not_null(self) -> Cond<R> {
        Cond::wrap(self.sq().is_not_null())
    }

    /// `column IN (subquery)`. The subquery comes from the same handle (`handle.sub(…)`), so it is filtered by
    /// tenant like every other query.
    pub fn in_sub<S: Record>(self, sub: super::query::Sub<S, T>) -> Cond<R> {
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
    pub fn exists_in<S: Record, U>(
        self,
        sub: super::query::Sub<S, U>,
        inner: Col<S, T>,
    ) -> Cond<R> {
        let mut statement = sub.statement;
        statement.and_where(inner.sq().equals((table::<R>(), Alias::new(self.name))));
        let mut condition = Cond::wrap(sea_query::Expr::exists(statement));
        condition.subs = sub.subs;
        // Cùng một bảng: tên cột đủ tên bảng ở câu con chỉ tới dòng của câu con, điều kiện tương quan thành luôn đúng
        // — từ chối thay vì trả sai.
        if S::TABLE == R::TABLE {
            condition.subs.push(SubOrigin::SameTable(R::TABLE));
        }
        condition
    }

    /// Join condition `self = other`.
    pub fn eq_col<S: Record>(self, other: Col<S, T>) -> On<R, S> {
        On { expr: self.sq().equals((table::<S>(), Alias::new(other.name))), _marker: PhantomData }
    }
}

impl<R: Record, T: super::value::Settable> Col<R, T> {
    /// This column in the list of columns an `on_conflict_update` rewrites. Only settable columns: never
    /// `tenant_id`.
    pub const fn updated(self) -> Updated<R> {
        Updated { name: self.name, _marker: PhantomData }
    }
}

impl<R: Record, T: super::value::Settable> Col<R, T> {
    /// `column = expr` in the update list of [`on_conflict_set`](super::Insert::on_conflict_set), e.g.
    /// `R::FAILURES.set_to(R::FAILURES.expr() + Expr::value(1))`: columns in `expr` read the existing row. Only
    /// settable columns: never `tenant_id`.
    pub fn set_to(self, expr: impl Into<Expr<R, T>>) -> Assignment<R> {
        let expr = expr.into();
        Assignment { name: self.name, inner: expr.inner, subs: expr.subs, _marker: PhantomData }
    }
}

/// `column = expr` in the update list of `on_conflict_set` (`R::X.set_to(…)`).
#[non_exhaustive]
pub struct Assignment<R> {
    pub(crate) name: &'static str,
    pub(crate) inner: sea_query::Expr,
    pub(crate) subs: Subs,
    _marker: PhantomData<fn() -> R>,
}

// Cột UUID, kể cả cột cho phép NULL (`Option<Uuid>`: dòng NULL không bao giờ nằm `IN` câu con).
impl<R: Record, K: super::value::UuidKey> Col<R, K> {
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

/// A settable column in the update list of `on_conflict_update` (`R::X.updated()`).
#[non_exhaustive]
pub struct Updated<R> {
    pub(crate) name: &'static str,
    _marker: PhantomData<fn() -> R>,
}

// Cột chữ, kể cả cột cho phép NULL (`LIKE` trên NULL cho NULL: dòng NULL không bao giờ khớp).
impl<R: Record, T: super::value::Text> Col<R, T> {
    /// Contains `text`, ignoring case, with `%`, `_` and `\` in `text` matched literally. ASCII letters ignore
    /// case on both databases, and every letter matches when typed as stored (`Ưu` finds `Ưu đãi`). Other letters
    /// in another case depend on the database's `LOWER`: SQLite folds only ASCII (`ưu` does not find `Ưu đãi`);
    /// Postgres follows the database's locale (`LC_CTYPE`) — a UTF-8 locale folds every letter (`ưu` finds it), the
    /// `C` locale behaves like SQLite. For the same result on both, search a column stored folded
    /// (`autoxide_kernel::unstable::search::fold`) with [`contains_verbatim`](Self::contains_verbatim).
    pub fn contains(self, text: &str) -> Cond<R> {
        self.lowered_like(text, |text| format!("%{text}%"))
    }

    /// Starts with `prefix`, ignoring case like [`contains`](Self::contains), matched literally. `LOWER(column)`
    /// does not use a plain index on the column: on a large table, search a column stored folded and indexed.
    pub fn starts_with(self, prefix: &str) -> Cond<R> {
        self.lowered_like(prefix, |prefix| format!("{prefix}%"))
    }

    // `LOWER(cột) LIKE <mẫu hạ hết> OR LOWER(cột) LIKE <mẫu chỉ hạ ASCII>`: vế đầu khớp trên Postgres có locale UTF-8
    // (`LOWER` hạ mọi chữ), vế sau khớp trên SQLite và Postgres locale `C` (`LOWER` chỉ hạ ASCII, nên chữ có dấu phải giữ nguyên như người dùng gõ). Mẫu
    // không có chữ ngoài ASCII thì hai vế như nhau, chỉ gửi một.
    fn lowered_like(self, text: &str, shape: impl Fn(&str) -> String) -> Cond<R> {
        let like = |text: &str| {
            let pattern = shape(&crate::search::escape_like(text));
            lowered(self.sq()).like(LikeExpr::new(pattern).escape('\\'))
        };
        let (full, ascii) = (text.to_lowercase(), text.to_ascii_lowercase());
        if full == ascii {
            return Cond::wrap(like(&full));
        }
        Cond::from_condition(sea_query::Condition::any().add(like(&full)).add(like(&ascii)))
    }
}

// Cột chữ, kể cả cột cho phép NULL (NULL không khớp mẫu nào, trên cả hai database).
impl<R: Record, T: super::value::Text> Col<R, T> {
    /// Contains `text` exactly as written: case and accents count, `%`, `_` and `\` are ordinary characters.
    /// For a column stored already normalized ([`fold`](crate::search::fold) or
    /// [`exact_key`](crate::search::exact_key) form), where the caller normalizes `text` the same way; to ignore
    /// case on raw text, use [`contains`](Self::contains). Same result on both databases (SQLite's `LIKE` alone
    /// ignores ASCII case, so the kernel adds a case-sensitive check that both databases evaluate alike).
    pub fn contains_verbatim(self, text: &str) -> Cond<R> {
        let pattern = format!("%{}%", crate::search::escape_like(text));
        let like = self.sq().like(LikeExpr::new(pattern).escape('\\'));
        if text.is_empty() {
            return Cond::wrap(like);
        }
        // `REPLACE` phân biệt hoa thường trên cả hai database: chuỗi đổi khi bỏ `text` ⇔ có chứa `text`.
        let removed: sea_query::Expr =
            Func::cust("REPLACE").arg(self.sq()).arg(text).arg("").into();
        Cond::wrap(like.and(removed.ne(self.sq())))
    }

    /// Starts with `prefix` exactly as written (case and accents count, matched literally), like
    /// [`contains_verbatim`](Self::contains_verbatim). Whether an index on the column helps depends on the database
    /// and the column's collation (on Postgres, only a `C` collation or a `text_pattern_ops` index serves
    /// `LIKE 'prefix%'`); measure before relying on it.
    pub fn starts_with_verbatim(self, prefix: &str) -> Cond<R> {
        let pattern = format!("{}%", crate::search::escape_like(prefix));
        let like = self.sq().like(LikeExpr::new(pattern).escape('\\'));
        // Độ dài tính theo ký tự (`SUBSTR` của cả hai database đếm ký tự); `i32` vì Postgres chỉ có
        // `substr(text, integer, integer)`, tham số `bigint` không tự ép.
        let Ok(length) = i32::try_from(prefix.chars().count()) else {
            return Cond::wrap(sea_query::Expr::val(1).eq(0));
        };
        if length == 0 {
            return Cond::wrap(like);
        }
        let head: sea_query::Expr =
            Func::cust("SUBSTR").arg(self.sq()).arg(1_i32).arg(length).into();
        Cond::wrap(like.and(head.eq(prefix)))
    }

    /// Ends with `suffix` exactly as written (case and accents count, matched literally), like
    /// [`contains_verbatim`](Self::contains_verbatim). No index serves it.
    pub fn ends_with_verbatim(self, suffix: &str) -> Cond<R> {
        let pattern = format!("%{}", crate::search::escape_like(suffix));
        let like = self.sq().like(LikeExpr::new(pattern).escape('\\'));
        let Ok(length) = i32::try_from(suffix.chars().count()) else {
            return Cond::wrap(sea_query::Expr::val(1).eq(0));
        };
        if length == 0 {
            return Cond::wrap(like);
        }
        // Đuôi = `SUBSTR(cột, LENGTH(cột) - n + 1)`: cả hai database đếm ký tự; SQLite không có `RIGHT`, Postgres
        // không nhận vị trí âm. `LIKE` đứng trước bảo đảm cột dài ít nhất `n` ký tự.
        let length_of: sea_query::Expr = Func::cust("LENGTH").arg(self.sq()).into();
        let start = length_of.sub(length).add(1_i32);
        let tail: sea_query::Expr = Func::cust("SUBSTR").arg(self.sq()).arg(start).into();
        Cond::wrap(like.and(tail.eq(suffix)))
    }
}

impl<S: Record, T: DbValue> Col<S, T> {
    /// This column of a record joined into the query ([`Find::join`](super::Find::join)), selected in
    /// [`select`](super::Find::select) or [`with`](super::Find::with): read as `T`. Selecting it when `S` is not
    /// joined, or only left-joined (the row may be missing), fails when the query runs; use
    /// [`left_joined`](Self::left_joined) for a left join.
    pub const fn joined(self) -> Joined<S, T> {
        Joined { name: self.name, inner: true, _marker: PhantomData }
    }
}

impl<S: Record, T: super::value::Nullable> Col<S, T> {
    /// This column of a record joined with [`Find::left_join`](super::Find::left_join) (or `join`): read as
    /// `Option`, `None` when the row has no match. Selecting it when `S` is not joined fails when the query runs.
    pub const fn left_joined(self) -> Joined<S, T::Or> {
        Joined { name: self.name, inner: false, _marker: PhantomData }
    }
}

/// A column of a joined record in a `select` list ([`Col::joined`], [`Col::left_joined`]).
pub struct Joined<S, T> {
    name: &'static str,
    // `true`: phải là INNER JOIN (đọc `T` không `NULL`).
    inner: bool,
    _marker: PhantomData<fn() -> (S, T)>,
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
    access: &impl super::handle::Access,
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

/// The fail-closed check of a global record: its table must be one a module declared in
/// `control_plane_tables` (registered when the modules are built). A global record on any other table — a
/// tenant table read without the tenant filter — is refused on every handle, whatever the lint saw.
pub(crate) fn global_check<R: Record>() -> Option<&'static str> {
    (!R::Scope::TENANT && !super::check::is_control_plane(R::TABLE)).then_some(R::TABLE)
}

/// The checks of a record `R` on a handle of `access`, before anything is sent: [`global_check`], and on a handle of
/// `ControlPlane::tenant` a tenant record must be on a control-plane table.
pub(crate) fn scope_error<R: Record>(access: &impl super::handle::Access) -> Option<Error> {
    if let Some(table) = global_check::<R>() {
        return Some(global_refused(table));
    }
    outside_control_plane_check::<R>(access).map(outside_control_plane)
}

/// The table of tenant record `R` when a handle of `ControlPlane::tenant` must refuse it (not a control-plane table).
pub(crate) fn outside_control_plane_check<R: Record>(
    access: &impl super::handle::Access,
) -> Option<&'static str> {
    (R::Scope::TENANT && access.control_plane_rows() && !super::check::is_control_plane(R::TABLE))
        .then_some(R::TABLE)
}

pub(crate) fn outside_control_plane(table: &str) -> Error {
    Error::internal(format!(
        "record of `{table}` is a tenant table, not a control-plane table any module declares \
         (`control_plane_tables`): `ControlPlane::tenant` only reaches control-plane tables; the tenant's own tables \
         are in the tenant's database (`tenant.db()`)"
    ))
}

pub(crate) fn global_refused(table: &str) -> Error {
    Error::internal(format!(
        "record of `{table}` is `scope = global`, but `{table}` is not a control-plane table any module declares \
         (`control_plane_tables`): a tenant table's records are `scope = tenant`"
    ))
}

fn lowered(expr: sea_query::Expr) -> sea_query::Expr {
    Func::lower(expr).into()
}

/// `JOIN … ON` condition between records `R` and `S` (`R::X.eq_col(S::Y)`).
pub struct On<R, S> {
    pub(crate) expr: sea_query::Expr,
    _marker: PhantomData<fn() -> (R, S)>,
}

/// A typed expression over rows of `R`: a column, a value, arithmetic, `case_when`.
pub struct Expr<R, T> {
    pub(crate) inner: sea_query::Expr,
    pub(crate) subs: Subs,
    _marker: PhantomData<fn() -> (R, T)>,
}

impl<R, T> Expr<R, T> {
    fn wrap(inner: sea_query::Expr) -> Self {
        Expr { inner, subs: Vec::new(), _marker: PhantomData }
    }

    fn join(inner: sea_query::Expr, mut subs: Subs, more: Subs) -> Self {
        subs.extend(more);
        Expr { inner, subs, _marker: PhantomData }
    }
}

impl<R: Record, T: DbValue> Expr<R, T> {
    /// A constant.
    pub fn value(value: T) -> Self {
        Expr::wrap(sea_query::Expr::val(value.into_value().0))
    }

    /// `COALESCE(value, fallback)`: `value` unless it is `NULL`, then `fallback`. The result has the type of
    /// `fallback`: `T` when the fallback is never `NULL` (`coalesce(R::PAID_AT, Expr::value(now))` reads as
    /// `Timestamp`), `Option<T>` otherwise — so `SET first_order_at = COALESCE(first_order_at, :at)` is
    /// `set_expr(R::FIRST_ORDER_AT, Expr::coalesce(R::FIRST_ORDER_AT, Expr::value(Some(at))))`. Works in
    /// `select((…))`, in conditions ([`eq`](Self::eq)…) and in `set_expr`.
    pub fn coalesce<V>(
        value: impl Into<Expr<R, Option<V>>>,
        fallback: impl Into<Expr<R, T>>,
    ) -> Self
    where
        T: Fallback<V>,
    {
        let (value, fallback) = (value.into(), fallback.into());
        Expr::join(Func::coalesce([value.inner, fallback.inner]).into(), value.subs, fallback.subs)
    }

    /// `expr = other`. `other` is another expression of the same record (`R::QUANTITY.expr() - R::RELEASED.expr()`),
    /// a column, or a constant (`Expr::value(0)`). A nullable side may face a non-nullable one (`Option<T>` against
    /// `T`, [`Comparable`]); a `NULL` on either side never matches, on both databases (SQL semantics), for every
    /// comparison including [`ne`](Self::ne).
    pub fn eq<U: Comparable<T>>(self, other: impl Into<Expr<R, U>>) -> Cond<R> {
        self.compare(other.into(), |left, right| left.eq(right))
    }

    /// `expr <> other`; see [`eq`](Self::eq).
    pub fn ne<U: Comparable<T>>(self, other: impl Into<Expr<R, U>>) -> Cond<R> {
        self.compare(other.into(), |left, right| left.ne(right))
    }

    /// `expr > other`; see [`eq`](Self::eq).
    pub fn gt<U: Comparable<T>>(self, other: impl Into<Expr<R, U>>) -> Cond<R> {
        self.compare(other.into(), |left, right| left.gt(right))
    }

    /// `expr >= other`; see [`eq`](Self::eq).
    pub fn gte<U: Comparable<T>>(self, other: impl Into<Expr<R, U>>) -> Cond<R> {
        self.compare(other.into(), |left, right| left.gte(right))
    }

    /// `expr < other`; see [`eq`](Self::eq).
    pub fn lt<U: Comparable<T>>(self, other: impl Into<Expr<R, U>>) -> Cond<R> {
        self.compare(other.into(), |left, right| left.lt(right))
    }

    /// `expr <= other`; see [`eq`](Self::eq).
    pub fn lte<U: Comparable<T>>(self, other: impl Into<Expr<R, U>>) -> Cond<R> {
        self.compare(other.into(), |left, right| left.lte(right))
    }

    // Điều kiện mang theo nguồn gốc subquery của cả hai vế, để query ngoài cùng vẫn kiểm được khách.
    fn compare<U>(
        self,
        other: Expr<R, U>,
        operator: impl FnOnce(sea_query::Expr, sea_query::Expr) -> sea_query::Expr,
    ) -> Cond<R> {
        let mut subs = self.subs;
        subs.extend(other.subs);
        let mut condition = Cond::wrap(operator(self.inner, other.inner));
        condition.subs = subs;
        condition
    }

    /// `CASE WHEN condition THEN then ELSE otherwise END`.
    pub fn case_when(mut condition: Cond<R>, then: Expr<R, T>, otherwise: Expr<R, T>) -> Self {
        let mut subs = std::mem::take(&mut condition.subs);
        subs.extend(then.subs);
        Expr::join(
            sea_query::Expr::case(condition.render_any_backend(), then.inner)
                .finally(otherwise.inner)
                .into(),
            subs,
            otherwise.subs,
        )
    }
}

/// The type of the fallback of [`Expr::coalesce`] for a nullable `T`: `T` itself (the result is never `NULL`) or
/// `Option<T>`. Sealed: only the kernel implements it.
pub trait Fallback<T>: DbValue + fallback::Sealed<T> {}

mod fallback {
    pub trait Sealed<T> {}
    impl<T: super::DbValue> Sealed<T> for T {}
    impl<T: super::DbValue> Sealed<T> for Option<T> where Option<T>: super::DbValue {}
}

impl<T: DbValue> Fallback<T> for T {}

/// The type of the right side of an [`Expr`] comparison whose left side is `T`: `T` itself, `Option<T>` against `T`,
/// or `T` against `Option<T>` (a nullable column compared with a non-nullable one; `NULL` never matches). Sealed:
/// only the kernel implements it.
pub trait Comparable<T>: DbValue + comparable::Sealed<T> {}

mod comparable {
    pub trait Sealed<T> {}
    impl<T: super::DbValue> Sealed<T> for T {}
    impl<T: super::DbValue> Sealed<T> for Option<T> where Option<T>: super::DbValue {}
    impl<T: super::DbValue> Sealed<Option<T>> for T where Option<T>: super::DbValue {}
}

impl<T: DbValue> Comparable<T> for T {}
impl<T: DbValue> Comparable<T> for Option<T> where Option<T>: DbValue {}
impl<T: DbValue> Comparable<Option<T>> for T where Option<T>: DbValue {}
impl<T: DbValue> Fallback<T> for Option<T> where Option<T>: DbValue {}

impl<R: Record, T: DbValue> From<Col<R, T>> for Expr<R, T> {
    fn from(column: Col<R, T>) -> Self {
        column.expr()
    }
}

// Phép toán trên số nguyên của cột (`a - b`, `-a`): cài các trait `std::ops` như cài toán tử trong TypeScript
// không làm được — Rust cho định nghĩa `+`, `-` cho kiểu của mình. `macro_rules!`: cùng một khối cho `i64` và `i32`
// (cột đếm `INTEGER` đọc ra `i32`; Postgres không cho đọc `int4` thành `i64`).
macro_rules! integer_ops {
    ($($ty:ty),*) => {$(
        impl<R: Record> std::ops::Add for Expr<R, $ty> {
            type Output = Expr<R, $ty>;
            fn add(self, other: Self) -> Self {
                Expr::join(self.inner.add(other.inner), self.subs, other.subs)
            }
        }

        impl<R: Record> std::ops::Sub for Expr<R, $ty> {
            type Output = Expr<R, $ty>;
            fn sub(self, other: Self) -> Self {
                Expr::join(self.inner.sub(other.inner), self.subs, other.subs)
            }
        }

        impl<R: Record> std::ops::Mul for Expr<R, $ty> {
            type Output = Expr<R, $ty>;
            fn mul(self, other: Self) -> Self {
                Expr::join(self.inner.mul(other.inner), self.subs, other.subs)
            }
        }

        impl<R: Record> std::ops::Neg for Expr<R, $ty> {
            type Output = Expr<R, $ty>;
            fn neg(self) -> Self {
                Expr::join(sea_query::Expr::val(<$ty>::default()).sub(self.inner), self.subs, Vec::new())
            }
        }
    )*};
}

integer_ops!(i64, i32);

/// An aggregate over rows of `R`, for `select((…))` with `group_by`.
pub struct Agg<R, T> {
    pub(crate) inner: sea_query::Expr,
    pub(crate) subs: Subs,
    _marker: PhantomData<fn() -> (R, T)>,
}

impl<R, T> Agg<R, T> {
    fn new(inner: sea_query::Expr, subs: Subs) -> Self {
        Agg { inner, subs, _marker: PhantomData }
    }
}

// `CAST(COALESCE(x, 0) AS BIGINT)`: Postgres trả `numeric` cho `SUM(bigint)`, SQLite trả NULL khi không có dòng —
// ép về cùng một kiểu để module luôn đọc `i64` trên cả hai database.
fn bigint(expr: sea_query::Expr) -> sea_query::Expr {
    Func::cast_as(Func::coalesce([expr, sea_query::Expr::val(0_i64)]), Alias::new("BIGINT")).into()
}

/// `SUM(expr)` as `i64` (0 when no row).
pub fn sum<R: Record>(expr: impl Into<Expr<R, i64>>) -> Agg<R, i64> {
    let expr = expr.into();
    Agg::new(bigint(Func::sum(expr.inner).into()), expr.subs)
}

/// `COUNT(*)` as `i64`.
pub fn count<R: Record>() -> Agg<R, i64> {
    Agg::new(bigint(Func::count(sea_query::Expr::cust("*")).into()), Vec::new())
}

/// `COUNT(DISTINCT column)` as `i64`.
pub fn count_distinct<R: Record, T: DbValue>(column: Col<R, T>) -> Agg<R, i64> {
    Agg::new(bigint(Func::count_distinct(column.sq()).into()), Vec::new())
}

/// `MAX(column)`; `None` when no row.
pub fn max<R: Record, T: DbValue>(column: Col<R, T>) -> Agg<R, Option<T>>
where
    Option<T>: DbValue,
{
    Agg::new(Func::max(column.sq()).into(), Vec::new())
}

/// `MIN(column)`; `None` when no row.
pub fn min<R: Record, T: DbValue>(column: Col<R, T>) -> Agg<R, Option<T>>
where
    Option<T>: DbValue,
{
    Agg::new(Func::min(column.sq()).into(), Vec::new())
}

/// One item of a `select((…))` list (up to 12): a column, an aggregate, an expression (e.g. a `case_when` flag) or a
/// column of a joined record ([`Col::joined`]).
pub trait Selectable<R>: Sized {
    /// The type read back.
    type Out: DbValue;
    /// The expression and the tenants of the subqueries inside it.
    #[doc(hidden)]
    fn select_expr(self) -> (sea_query::Expr, Vec<SubOrigin>);
    /// The joined table it reads, and whether that join must be an inner join.
    #[doc(hidden)]
    fn joined_table(&self) -> Option<(&'static str, bool)> {
        None
    }
}

impl<R: Record, S: Record, T: DbValue> Selectable<R> for Joined<S, T> {
    type Out = T;
    fn select_expr(self) -> (sea_query::Expr, Vec<SubOrigin>) {
        (qualified::<S>(self.name), Vec::new())
    }
    fn joined_table(&self) -> Option<(&'static str, bool)> {
        Some((S::TABLE, self.inner))
    }
}

impl<R: Record, T: DbValue> Selectable<R> for Col<R, T> {
    type Out = T;
    fn select_expr(self) -> (sea_query::Expr, Vec<SubOrigin>) {
        (self.sq(), Vec::new())
    }
}

impl<R: Record, T: DbValue> Selectable<R> for Expr<R, T> {
    type Out = T;
    fn select_expr(self) -> (sea_query::Expr, Vec<SubOrigin>) {
        (self.inner, self.subs)
    }
}

impl<R: Record, T: DbValue> Selectable<R> for Agg<R, T> {
    type Out = T;
    fn select_expr(self) -> (sea_query::Expr, Vec<SubOrigin>) {
        (self.inner, self.subs)
    }
}

/// A whole `select((…))` list (a tuple of [`Selectable`]); each row reads as `Out`.
pub trait Selection<R> {
    /// The tuple each row is read as.
    type Out;
    #[doc(hidden)]
    fn exprs(self) -> Vec<(sea_query::Expr, Vec<SubOrigin>)>;
    /// The joined tables the list reads ([`Selectable::joined_table`]).
    #[doc(hidden)]
    fn joined_tables(&self) -> Vec<(&'static str, bool)>;
}

macro_rules! selections {
    ($( ($($name:ident $index:tt),+) )*) => {$(
        impl<Rec: Record, $($name: Selectable<Rec>),+> Selection<Rec> for ($($name,)+) {
            type Out = ($($name::Out,)+);
            fn exprs(self) -> Vec<(sea_query::Expr, Vec<SubOrigin>)> {
                vec![$(self.$index.select_expr()),+]
            }
            fn joined_tables(&self) -> Vec<(&'static str, bool)> {
                [$(self.$index.joined_table()),+].into_iter().flatten().collect()
            }
        }
    )*};
}

selections! {
    (A 0)
    (A 0, B 1)
    (A 0, B 1, C 2)
    (A 0, B 1, C 2, D 3)
    (A 0, B 1, C 2, D 3, E 4)
    (A 0, B 1, C 2, D 3, E 4, F 5)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11)
}
