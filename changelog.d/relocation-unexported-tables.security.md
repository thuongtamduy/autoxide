- Tenant split / merge: a tenant's own view of its request (`GET /api/v1/kernel/tenant/relocation-requests/{id}`, tool
  `kernel.get_relocation_request`) leaves out the tables a module keeps out of the tenant's data export
  (`Manifest::unexported_tables`): no row count in the plan or the run, no conflict or warning about them, and a plan
  total without them. Conflicts and blocking reasons about them become one blocker `tenancy.relocation_withheld`, and
  an internal error or a count of conflicts found after the plan shows as a generic sentence. Platform staff still see
  every table.
