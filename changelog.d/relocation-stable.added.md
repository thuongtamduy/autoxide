- A module in its own repository can declare how its tables travel when a tenant is split or merged with the stable API:
  `Manifest::relocation` with `autoxide_kernel::tenancy::{Relocation, OnSplit, CombineRow}` (moved from
  `unstable::tenancy`, where `Split` and `Merge` are now `tenancy::OnSplit` and `unstable::tenancy::OnMerge`).
- Tables with one row per tenant: `Relocation::one_per_tenant` keeps the receiving tenant's row on a merge,
  `one_per_tenant_combined` lets the module fold both rows into one, exactly once per run.
- Test kit: `relocation_violations` lists what is wrong with the declarations of a module; `TestApp::split_tenant` and
  `TestApp::merge_tenant` run a real split and merge on the rows of a test.
