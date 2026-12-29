- **Limits per tenant instead of plans.** After the upgrade every module and feature is on for every tenant. A migration turns
  plans into limit levels: the default plan's levels become the default ones, and a tenant on another plan keeps exactly the
  levels it had. When a plan that applies to an active tenant leaves out a module or a feature, the migration stops before it
  changes anything and names the plans. Then, on the previous version:
  1. for each tenant that must not get what its plan left out (a customer who has not paid, say), suspend it
     (`autoxide tenant suspend <tenant>`), or, when only `auth.api_keys` or `auth.scim` was left out, revoke its API keys and
     SCIM tokens: those issued earlier would work again;
  2. set `modules` and `features` of the named plans to `["*"]` (`PATCH /api/v1/kernel/plans/{plan}`) and upgrade again.
  No data of a module that was off is deleted. Its jobs run and its pages answer again; events it missed are not
  delivered later. A suspended tenant gets every module when it is resumed.
- An outside billing module (one that publishes `dyn Entitlements`) is not seen by that check: the modules and features it
  withheld, and the tenants it held read-only, are open after the upgrade. Suspend those tenants, or set them read-only
  (`autoxide tenant read-only <tenant>`), before upgrading.
- Roles and API keys of your own that hold `kernel.plans.read` or `kernel.plans.manage`: give them `kernel.limits.read` or
  `kernel.limits.manage`. Webhooks and handlers of `kernel.plan_changed` / `kernel.tenant_plan_changed`: subscribe to
  `kernel.limits_changed`. Remove `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS` from the configuration.
- Rolling back builds one plan with every module and feature that carries the current levels; the plans of before are not
  restored.
