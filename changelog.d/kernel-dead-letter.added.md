- Kernel: the dead-letter queue over REST and MCP, within the caller's tenant. `GET /api/v1/kernel/dead-letter/jobs`
  and `POST /api/v1/kernel/dead-letter/jobs/{module}/{id}/retry` list and queue again a module's jobs that failed for
  good; `GET /api/v1/kernel/dead-letter/events` and `POST /api/v1/kernel/dead-letter/events/{id}/retry` do the same
  for event deliveries to one subscriber (event `kernel.event_delivery_retried`). Reading needs `kernel.jobs.read`,
  retrying `kernel.jobs.manage`; MCP tools `kernel.list_dead_jobs`, `kernel.retry_dead_job`,
  `kernel.list_dead_event_deliveries`, `kernel.retry_dead_event_delivery`.
- Kernel MCP tools for REST endpoints that had none: `kernel.list_jobs`, `kernel.get_job`, `kernel.retry_job`,
  `kernel.list_work`, `kernel.count_work`, `kernel.find_records`, `kernel.get_record_activity`,
  `kernel.list_record_types`, `kernel.list_ops_alerts`. Each calls the same service as REST, with the same permission
  and paging parameters.
