- Tenant merge: `tenancy.relocation_remap_invalid` is replaced by one code per broken rule of a module's merge remap
  (`tenancy.relocation_remap_not_one_to_one`, `…_too_many`, `…_unknown_rows`, `…_onto_kept`, `…_not_copied`,
  `…_retained`, `…_referenced_by`, `…_column_not_copied`, `…_column_not_uuid`, `…_column_sealed`, `…_column_twice`),
  so every message is translated whole.
- `tenant_move_busy` names the work still held by a worker for a tenant being moved, split or merged (it said "the old
  placement", wrong for a split or merge).
