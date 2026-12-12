- Kernel: `Permission::scoped` and `OrgTarget::new` are removed, and `Principal::grants` / `Principal::home_org` are
  no longer public. Declare a unit-level permission with `ScopedPermission::new`, name a record with
  `OrgTarget::owned` / `OrgTarget::unowned`, pick a new record's unit with `Principal::default_unit`, and check or
  filter with `require_at` / `check` / `scope`.
