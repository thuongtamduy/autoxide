- Tenant data export: two requests at the same moment make one run on Postgres too (a partial unique index allows
  one unfinished export per tenant); a run whose job runs out of retries, including when the worker stops during
  the last attempt, ends `failed` instead of staying `running`; while the tenant is being moved the run waits and
  no audit event is written into the old placement.
- Tenant move: a move whose background job stopped during its last attempt is marked `gave_up` too.
