- Plans and limits per tenant, built into the core ("plans are data"): platform staff create plans
  (modules, features, a level per declared limit, `null` = unlimited) under `/api/v1/kernel/plans`, put a
  tenant on one with its own levels (`PUT /api/v1/kernel/tenants/{id}/plan`), and can make one plan the
  default; a tenant reads its own plan and usage at `GET /api/v1/kernel/plan` (`kernel.usage.read`). The
  same operations are MCP tools (`kernel.list_plans`, `kernel.set_tenant_plan`, `kernel.my_plan`…). Limits
  are enforced for real (`files.storage_bytes`, `auth.members`, `kernel.api_requests` → `429`…); with no
  plan nothing is limited, and the platform tenant never is. A module that publishes `dyn Entitlements`
  replaces the built-in plans. Guide: `docs/guides/plans.md`.
