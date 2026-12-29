- `POST /api/v1/privacy/subjects/{id}/erase` (MCP `privacy.erase_subject`) takes a user who has no account and no access in the tenant, such as
  a former member of staff of the parent tenant: every module of that tenant erases its part, and no other tenant is touched.
- `autoxide_kernel::unstable::accounts::AccountPresence::forget_on_request` (has a default) and
  `autoxide_kernel::unstable::tenancy::TenantDirectory::{erased_tenants, data_shared_until}`: which of some tenants were erased, and
  until when a 0.9 release split or merged a tenant.
- `autoxide_kernel::unstable::privacy::PeopleFound::holds`: whether any module holds data about a person, an error when one could not answer.
