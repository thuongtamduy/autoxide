- Tenant merge: a module can map rows of the merged tenant onto rows the receiving tenant already has
  (`Relocation::merge_remap` with a `MergeRemap` hook, unstable), so two independent tenants that both hold a built-in row
  under the same unique name can merge. The map is one-to-one. A mapped row and the rows that follow it are not copied,
  references to it are pointed to the receiving tenant's row, and the plan warns `relocation_merge_remap` instead of
  listing a `unique` conflict; a rewritten reference that collides at the receiving tenant is a `unique` conflict. A
  mapping onto a row the receiving tenant does not have (`tenancy.relocation_remap_missing`) or one that breaks the
  contract (a `tenancy.relocation_remap_*` code naming the broken rule) refuses the run.
