- Access: `ScopedPermission` declares a permission on data at a unit. It has no `require` / `has`: a handler refuses
  early with `Principal::may_attempt`, and the service checks the record with `require_at` / `require_write_at` /
  `check`, filters lists with `scope`, and picks a new record's unit with `Principal::default_unit` (which respects an
  API key's unit fence and answers 422 `org_required` when the caller works at several units). The checks take both
  `Permission` and `ScopedPermission` while modules move.
- Access: `OrgTarget::owned(org, owner)` and `OrgTarget::unowned(org)` say whether the kind of record has an owner
  column; with `owned`, depth `own` does not reach a record whose owner is empty (as lists filtered with the owner
  column already did).
- `cargo xtask check` rule `scoped-check`: a crate that only checks that the caller holds a unit-level permission
  somewhere, and never checks it at a record's unit, fails the gate.
