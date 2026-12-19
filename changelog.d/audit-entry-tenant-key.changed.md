- Module `audit`: audit entries are keyed by (`tenant_id`, `id`) (migration `m0006_entry_tenant_key`; see the
  upgrade note for how long it takes). A branch split off with its audit history can now be merged into another
  tenant on the same database as the original tenant without losing entries. A checkpoint file that is not valid JSON,
  or a different checkpoint for the same sequence, answers `409 audit.chain_broken` instead of `503`.
