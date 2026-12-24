- `Schedule::daily` runs a job once a day at a local time of an IANA time zone, exactly once per local date across
  daylight saving time; a turn missed while no server ran is made up for once.
- `Schedule::for_each_tenant` queues one job per active tenant each turn (`JobContext::tenant` is that tenant), in
  batches, once however many servers run; `spread_over` spreads the runs. `GET /api/v1/kernel/modules` shows
  `daily_at`, `time_zone` and `each_tenant` of a schedule.
- `Manifest::after_missed_events` names a job the kernel runs for a tenant after the module missed events while it was
  turned off, not in the tenant's plan or held read-only by it, so the module can compare its state with the current one.
