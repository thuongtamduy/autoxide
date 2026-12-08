- `automations`: a run records the person who created its rule (`rule_owner`, filled for older runs by migration
  `m0008_run_owner`), so with depth `own` the list of runs and the work items "runs waiting for approval" and "rules
  that paused themselves" leave out the runs and rules of other people's rules.
- `support`: a member of staff who holds `support.tickets.reply` only at depth `own` and opens a ticket for a
  customer gets the ticket assigned to them, so they can read and answer it. `GET /api/v1/support/policies/{org_id}`
  now checks the unit: a unit outside the caller's scope answers 403 `org_out_of_scope`.
- `catalog`: starting a product draft from images checks the write rule for the draft's unit also when `org_id` is
  left out (the caller's default unit), and again inside the write transaction (403 `org_frozen` in an inactive
  unit). Creating a rounding rule, shared by the whole tenant, needs `catalog.prices.write` at the tenant's root
  (403 `org_out_of_scope` when held only in a branch); listing them stays open to anyone who reads prices.
