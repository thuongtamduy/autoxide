- Hand-written SQL (`db.sql`): `:name` inside a string literal, a quoted name or a comment is no longer read as a
  parameter (`'mailto:info'` works), and `:tenant` inside a comment no longer counts as the tenant filter. The session
  check no longer refuses `u&1` (bitwise AND) on PostgreSQL or a column whose name starts with `dblink`.
- The request log prunes expired rows once an hour per database, instead of once per tenant (one statement that
  already covered every tenant of the database).
