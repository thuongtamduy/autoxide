- `GET /api/v1/auth/memberships/counts` (and MCP `auth.count_memberships`) pages by keyset over the organization
  units, by unit id: each page counts only its units and their ancestors, instead of reading the whole tree. The
  root is no longer forced first. Kernel: `OrgTree::units_page` and `OrgTree::ancestors_of`; `OrgTree::pairs` is
  removed.
- `GET /api/v1/auth/delegations/tenants` (and MCP `auth.list_child_tenants`) lists the tenants below in tree order
  (each right after its parent, siblings by id) with a new `depth` field, paged by keyset on a new index; the
  16-level limit is gone. The tenant register stores each tenant's path in the tenant tree (`kernel_tenants.path`,
  filled by migration `m0005_tenant_path`). Kernel: `TenantDirectory::tenant_descendants_page` replaces
  `TenantDirectory::tenant_descendants`. Tenant ancestors (delegation and guardrail checks) are read from the
  same path, so a chain deeper than 16 levels is no longer cut short.
- The tenant tree is at most 32 levels deep (the root tenant is level 1). Creating a tenant under a level-32 parent,
  or a split or merge that would go deeper, fails with 409 `tenant_too_deep`.
- MCP tools: the step-up check of a tool with several permissions no longer depends on their order, as in REST;
  a tool declared only with `or_requires` still needs one of its permissions.
