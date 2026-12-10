- Tenants: provisioning a tenant (`autoxide tenant provision`) is refused with `tenancy.relocation_in_progress`
  while the tenant is the target of an unfinished split or merge; the split provisions and activates its new
  tenant itself.
- Tenants: `kernel.tenant_created` is recorded at the platform tenant in the same transaction that activates the
  tenant, so it is never lost when the process stops right after activation, and is recorded exactly once.
