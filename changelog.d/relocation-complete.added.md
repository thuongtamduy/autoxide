- Splitting and merging tenants keeps what is about the data that goes. A module says so with new `Relocation` functions
  (stable): `follow_jobs`, `copy_jobs`, `stay_jobs`, `ephemeral_jobs` (jobs waiting for a later time run once, where their record is),
  `shared_from_above`, `shared_tree_from_above` (rows of a unit above the branch that the branch uses are copied to the
  new tenant), `binding_below` (rules set above the branch, such as a block list, come too), `by_record` (rows about a
  record of any module) and `held_by` (things several records use, such as files). `relocation_violations` of the test
  kit names the job kinds a module does not declare.
- `TenantDirectory::link_tenants` (stable): a link of an old mail keeps working after its data went to another tenant in a
  split or merge. A module opts in link by link (`LinkTenants::ensure_complete` tells when a tenant could not be reached); `resolve_link_token` stays strict, so links that sign someone in or
  reset a password do not follow.
- The plan of a split or merge has `kept` (rows the source keeps too) and `scheduled` (waiting jobs that go) for each
  table, and warns about waiting jobs nobody declares (`relocation_jobs_undeclared`, `relocation_jobs_unnamed`), records
  it cannot tell the fate of (`relocation_records_unknown`) and references to another branch
  (`relocation_shared_elsewhere`).
