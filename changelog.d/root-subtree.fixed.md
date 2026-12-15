- Kernel: in a tenant that has not built an organization tree yet, a grant of depth `subtree` at the tenant's root
  (and the unit fence of an API key at the root) now covers the root itself, as `unit`, `own` and `tenant` there
  already did and as it does once the tree exists — both in per-record checks and in list filters.
  `PermissionHolders` of module `auth` lists those holders too. Nothing else widens: a `subtree` grant at a unit that
  is not in the tree still covers nothing.
