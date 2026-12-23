- Splitting or merging a tenant no longer leaves rows behind silently: a table that its module does not declare and the
  kernel does not know for certain blocks the run (`tenancy.relocation_table_undeclared`) instead of a warning. Until
  now child rows without an `org_id` stayed with the old tenant while their parents left.
- Merging two tenants that both have their row of a table with one row per tenant no longer drops the merged tenant's row
  silently, nor fails after both tenants stopped serving: the plan reports it as a conflict or follows the declaration.
- Module `notifications`: a merge that drops the merged tenant's branding because the receiving tenant has its own now says
  so in the plan.
- Module `auth`: merging two tenants that both chose how platform staff may enter them no longer fails; the receiving
  tenant keeps its own choice (or the strict default), never the merged tenant's.
