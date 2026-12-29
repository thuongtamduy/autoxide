- Parent and child tenants, and with them delegations and guardrails between tenants. Every tenant stands on its own. The tree of units
  **inside** a tenant (module `organizations`) stays, and platform staff enter a tenant with a support grant as before.
  - REST `/api/v1/auth/delegations`, `/api/v1/auth/delegations/{id}`, `/api/v1/auth/delegations/tenants`, `/api/v1/auth/guardrails`,
    `/api/v1/auth/guardrails/applied` and `/api/v1/auth/guardrails/{tenant_id}`; `parent_id` when creating a tenant, in what is
    returned about one, and as a filter of `GET /api/v1/kernel/tenants`; `tenant create --parent`.
  - MCP tools `auth.list_child_tenants`, `auth.list_delegations`, `auth.revoke_delegation`, `auth.list_guardrails`, `auth.applied_guardrails`,
    `auth.set_guardrail` and `auth.remove_guardrail`.
  - Permissions `auth.delegations.read`, `auth.delegations.manage`, `auth.guardrails.read` and `auth.guardrails.manage`.
  - Events `auth.delegation_granted`, `auth.delegation_revoked`, `auth.guardrail_set` and `auth.guardrail_removed`; the error codes
    `auth.delegation_*`, `auth.guardrail_*`, `tenant_has_children`, `tenant_too_deep` and `tenant_parent_unavailable`; the reason
    `outside_guardrail` of a 403.
  - The tables `auth_delegation` and `auth_tenant_guardrails`, and the columns `parent_id` and `path` of `kernel_tenants`.
- **Breaking (Rust), for modules in their own repository.** `TenantDirectory::tenant_ancestors` and `tenant_descendants_page`,
  `unstable::tenancy::ChildTenant`, `NewTenant::parent_id` and `Principal::outside_guardrail` are gone. A module that passes data from one
  tenant to others names the tenants itself. `autoxide_testkit`: `child_tenant` of the `TestApp` builder; use `tenant`.
