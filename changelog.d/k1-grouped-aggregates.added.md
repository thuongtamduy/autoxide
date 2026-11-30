- The kernel's `db` layer aggregates without hand-written SQL: `Grouped` gains `having` (`Having` conditions built
  from `sum(…)`, `count()`… with `eq`/`gt`/…, combined with `all`/`any`/`!`), `order_by_agg_asc`/`order_by_agg_desc`,
  `limit`, `group_by_expr` (group by an expression such as a `CASE`, also selectable), `count_groups` (the number
  of groups, counted over a subquery) and `page_ranked` (a keyset page ranked by a total, ties broken by the group
  key, `total` = number of groups). Every statement, the count's subquery included, stays filtered by the handle's
  tenant, on SQLite and Postgres.
