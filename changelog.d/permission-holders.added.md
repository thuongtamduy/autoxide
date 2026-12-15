- Kernel (experimental, `unstable::access`): `PermissionHolders` lists, one keyset page at a time, the accounts that
  hold a permission at an organization unit — exactly those for whom the permission check at that unit passes, with
  options for grants held only at the unit or anywhere below it. Module `auth` provides it; `autoxide-testkit` has
  `FakeHolders` for module tests.
