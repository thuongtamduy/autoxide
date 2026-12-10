- `GET /api/v1/kernel/tenants` with `expand=subscription,usage` or `near_limit=true` reads the plans and the usage
  ledger of the whole page with a fixed number of queries, instead of a few queries per tenant.
- Plans: a batch of counted API requests (`kernel.api_requests`) that does not fit in what is left of the month is no
  longer dropped whole: the part that fits is counted, only the excess is refused (`quota_exhausted`).
- Plans: a tenant merged into another one no longer keeps its plan assignment and usage ledger (as an erased tenant
  already did): deleting its plan is no longer refused with `plan_in_use`, and the upkeep job removes the rows.
