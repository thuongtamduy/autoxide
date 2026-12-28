- `POST /api/v1/privacy/subjects/{id}/erase` (MCP `privacy.erase_subject`) takes a user who has no account and no access in the tenant, such as
  a customer who came with a split: every module of that tenant erases its part, and no other tenant is touched.
- `autoxide_kernel::unstable::accounts::AccountPresence::forget_on_request` (has a default) and
  `autoxide_kernel::unstable::tenancy::TenantDirectory::{tenant_sources, tenant_relatives, erased_tenants}`: the tenants whose rows a tenant
  received in splits and merges, which of those related to it were erased or are suspended, and which of some tenants were erased.
- `autoxide_kernel::unstable::tenancy::RelocationCheck::before_freeze` (has a default): work a module must finish for a tenant before a
  split or merge freezes it.
- `autoxide_kernel::unstable::privacy::PeopleFound::holds`: whether any module holds data about a person, an error when one could not answer.
