- `TenantDirectory::link_tenants` no longer leads to a tenant split off before the data of the link reached the tenant
  it left: it follows splits and merges in the order they ran.
