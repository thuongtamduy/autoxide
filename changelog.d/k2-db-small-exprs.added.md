- Kernel data layer (`autoxide_kernel::db`): `Expr::{eq, ne, gt, gte, lt, lte}` compare an expression with another
  expression, a column or a constant of the same record (a nullable side may face a non-nullable one; `NULL` never
  matches); `Expr::coalesce` (usable in `select`, in those conditions and in `set_expr`); `Insert::on_conflict_set` with `Col::set_to` for upserts
  whose update is an expression (`failures = failures + 1`), keeping the tenant rule of `on_conflict_update`;
  `Col::{contains_verbatim, starts_with_verbatim}` for case-sensitive, literal text matching that behaves the same on
  SQLite and PostgreSQL.
- `time::TimeZone::fixed` builds a zone at a fixed offset from UTC (under 24 hours); its `name()` is the offset
  (`+07:00`).
