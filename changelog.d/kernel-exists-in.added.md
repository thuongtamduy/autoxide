- Kernel `db`: `Col::exists_in(sub, inner)` filters by a correlated `EXISTS` subquery, with the same tenant rule as
  `in_sub`; use it for one page of a keyset list filtered by a subquery that matches many rows.
