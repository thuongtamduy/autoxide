- Kernel data layer (`autoxide_kernel::db`): `Expr::coalesce` (usable in `select`, in conditions through the new
  `Expr::{eq, ne, gt, gte, lt, lte}`, and in `set_expr`); `Insert::on_conflict_set` with `Col::set_to` for upserts
  whose update is an expression (`failures = failures + 1`), keeping the tenant rule of `on_conflict_update`;
  `Col::{contains_verbatim, starts_with_verbatim}` for case-sensitive, literal text matching that behaves the same on
  SQLite and PostgreSQL.
- `time::TimeZone::fixed` builds a zone at a fixed offset from UTC (under 24 hours); its `name()` is the offset
  (`+07:00`).
