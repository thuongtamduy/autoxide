- Kernel job queue on PostgreSQL: a worker's claim picks its jobs once, in a `MATERIALIZED` CTE, so one claim never
  takes more jobs than its limit.
