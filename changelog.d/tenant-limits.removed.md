- Plans of a tenant, built in and from an outside billing module alike: every registered module is on for every tenant, and
  only limits differ per tenant. Gone: `/api/v1/kernel/plans`, `/api/v1/kernel/plan`, `/api/v1/kernel/tenants/{id}/plan` and
  their MCP tools; the permissions `kernel.plans.read` / `kernel.plans.manage`; the plan features `auth.api_keys` and
  `auth.scim`; the errors `module_not_enabled`, `feature_not_enabled`, `plan_code_taken`, `plan_in_use`, `plan_not_found`,
  `plan_platform_tenant`; the events `kernel.plan_changed` and `kernel.tenant_plan_changed`; the setting
  `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS`; the tables `kernel_plans` and `kernel_tenant_plans`.
- The limit `kernel.sandboxes` and its constant `SANDBOXES_LIMIT`: a tenant has at most one sandbox.
- Fields that spoke of plans: `subscription_status` and `expand=subscription` of `GET /api/v1/kernel/tenants`, `feature` and
  `required_feature` of `POST /api/v1/me/can`, `state` and `required_feature` of navigation items, `features` and
  `always_enabled` of `GET /api/v1/kernel/modules`.
