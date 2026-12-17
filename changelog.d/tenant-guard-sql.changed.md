- Kernel: the runtime tenant guard accepts more valid hand-written SQL: `RIGHT JOIN` whose left side is one table (its
  `ON` filters that table), `FULL JOIN` filtered in `WHERE`, `HAVING x.tenant_id = ?` with `GROUP BY x.tenant_id`, and
  `t.tenant_id = excluded.tenant_id` in an upsert's `DO UPDATE … WHERE`.
