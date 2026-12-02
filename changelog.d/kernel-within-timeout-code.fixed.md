- Kernel data layer: a time-limited read (`Sql::within`) on PostgreSQL that runs out of time while the kernel is
  still opening its transaction, or while it rolls back, now returns `db.query_timeout` like any other stopped read,
  instead of an `internal_error` carrying SQLSTATE `57014`. Short limits on a busy server hit this.
